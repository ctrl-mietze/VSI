//! Reflective member lookup: `Class.getMethod/getDeclaredMethod`,
//! `Class.getConstructor/getDeclaredConstructor`, plus `Method` and
//! `Constructor`.
//!
//! **Signature resolution.** Java looks a method up by name and parameter
//! types; the VM dispatches on the full descriptor. The return type is
//! recovered from the `method_ids` of every loaded dex: a `method_id` exists
//! for each method the app defines and for each platform API the app
//! references anywhere. Search order:
//! - `getDeclaredMethod`: the class itself.
//! - `getMethod`: the class, then its superclass chain.
//!
//! If nothing matches, `NoSuchMethodException` is thrown, as on a device
//! where the member does not exist. Feature-detection idioms such as
//! kotlinx `Handler.createAsync` and AndroidX compat shims rely on this.
//!
//! **`Method.invoke(recv, Object[])`.**
//! - Arguments are unboxed per the parameter descriptors, and the return is
//!   boxed. `void` returns null.
//! - A null receiver means a static call. Host statics go through the
//!   normal static dispatch, so intrinsics answer them.
//! - An exception thrown by the target is wrapped in
//!   `InvocationTargetException`, with the original as its cause.
//! - Arity mismatches throw `IllegalArgumentException`.
//!
//! **Deviations.**
//! - Access checks are not enforced (`setAccessible` is a no-op).
//! - `getModifiers` reports `public`, plus `static` when the method is
//!   known static.
//! - `getMethods()` / `getDeclaredMethods()` enumeration is not provided.

use crate::engine::Engine;
use crate::err::{Throwable, VmExit};
use crate::heap::{ElemKind, ObjRef};
use crate::value::Value;

const METHOD: &str = "Ljava/lang/reflect/Method;";
const CTOR: &str = "Ljava/lang/reflect/Constructor;";
const CLASS: &str = "Ljava/lang/Class;";

fn exc(c: &str, m: impl Into<String>) -> VmExit {
    VmExit::Exception(Throwable::new(c, m.into()))
}

fn str_field(vm: &Engine, r: ObjRef, f: &str) -> Option<String> {
    match vm.heap.get_field(r, f) {
        Ok(Value::Obj(s)) => vm.heap.as_str(s).ok().map(str::to_string),
        _ => None,
    }
}

pub(crate) fn class_desc(vm: &Engine, c: ObjRef) -> Option<String> {
    str_field(vm, c, "class_name").or_else(|| str_field(vm, c, "name"))
}

fn put_str(vm: &mut Engine, r: ObjRef, f: &str, s: &str) -> Result<(), VmExit> {
    let v = Value::Obj(crate::intrinsics::alloc_string(vm, s.to_string())?);
    crate::err::put_field_result(vm.heap.put_field(r, f, v))
}

pub(crate) fn new_method_object(
    vm: &mut Engine,
    declaring_class: &str,
    name: &str,
    signature: &str,
) -> Result<ObjRef, VmExit> {
    let method = vm.heap.alloc_instance(METHOD.to_string(), Vec::new())?;
    put_str(vm, method, "rd_decl", declaring_class)?;
    put_str(vm, method, "rd_name", name)?;
    put_str(vm, method, "rd_sig", signature)?;
    Ok(method)
}

pub(crate) fn new_constructor_object(
    vm: &mut Engine,
    declaring_class: &str,
    signature: &str,
) -> Result<ObjRef, VmExit> {
    let constructor = vm.heap.alloc_instance(CTOR.to_string(), Vec::new())?;
    put_str(vm, constructor, "rd_decl", declaring_class)?;
    put_str(vm, constructor, "rd_name", "<init>")?;
    put_str(vm, constructor, "rd_sig", signature)?;
    Ok(constructor)
}

/// "(Landroid/os/Looper;)" from a `Class[]` argument
fn params_desc(vm: &Engine, arr: Option<&Value>) -> Result<String, VmExit> {
    let mut s = String::from("(");
    if let Some(Value::Obj(a)) = arr {
        for v in vm.heap.as_array_elems(*a)?.0.iter() {
            match v {
                Value::Obj(c) => s.push_str(&class_desc(vm, *c).unwrap_or_default()),
                _ => {
                    return Err(exc(
                        "Ljava/lang/NullPointerException;",
                        "parameter type is null",
                    ))
                }
            }
        }
    }
    s.push(')');
    Ok(s)
}

/// full descriptor of `class.name(params…)` from the dex method_ids
fn find_sig(vm: &Engine, class: &str, name: &str, params: &str) -> Option<String> {
    for d in 0..vm.cp.dexes.len() {
        let dex = &vm.cp.dexes[d];
        for idx in 0..dex.method_ids.len() {
            let mid = &dex.method_ids[idx];
            if dex.type_str(mid.class_idx as u32) != class || dex.string(mid.name_idx) != name {
                continue;
            }
            if let Ok(mr) = vm.cp.method_ref(d, idx as u32) {
                if mr.proto.starts_with(params) {
                    return Some(mr.proto.clone());
                }
            }
        }
    }
    None
}

fn lookup(
    vm: &Engine,
    class: &str,
    name: &str,
    params: &str,
    inherited: bool,
) -> Option<(String, String)> {
    let mut cur = Some(class.to_string());
    let mut guard = 0;
    while let Some(c) = cur {
        if let Some(sig) = find_sig(vm, &c, name, params) {
            return Some((c, sig));
        }
        if !inherited || guard > 32 {
            break;
        }
        guard += 1;
        cur = vm.cp.superclass_of(&c);
    }
    None
}

fn is_static(vm: &mut Engine, class: &str, name: &str, sig: &str) -> Option<bool> {
    vm.cp
        .resolve_method(class, name, sig)
        .map(|(_, _, m)| m.access_flags & 0x0008 != 0)
}

fn param_types(sig: &str) -> Vec<String> {
    let Some(rest) = sig.strip_prefix('(') else {
        return Vec::new();
    };
    let inner = rest.split_once(')').map_or(rest, |(p, _)| p);
    let b = inner.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let start = i;
        while i < b.len() && b[i] == b'[' {
            i += 1;
        }
        if i >= b.len() {
            break;
        }
        if b[i] == b'L' {
            while i < b.len() && b[i] != b';' {
                i += 1;
            }
            if i >= b.len() {
                break;
            }
        }
        i += 1;
        out.push(inner[start..i].to_string());
    }
    out
}

fn unbox(vm: &Engine, desc: &str, v: &Value) -> Result<Value, VmExit> {
    if desc.len() != 1 {
        return Ok(v.clone());
    }
    let Value::Obj(b) = v else {
        return Err(exc(
            "Ljava/lang/IllegalArgumentException;",
            format!("null for primitive parameter {desc}"),
        ));
    };
    let cls = vm.heap.class_of(*b)?;
    let Ok(raw) = vm.heap.get_field(*b, "value") else {
        return Err(exc(
            "Ljava/lang/IllegalArgumentException;",
            format!("argument {cls} is not a primitive wrapper for {desc}"),
        ));
    };
    match (cls, desc, raw) {
        ("Ljava/lang/Boolean;", "Z", Value::Int(i)) => Ok(Value::Int(i32::from(i != 0))),
        ("Ljava/lang/Byte;", "B" | "S" | "I", Value::Int(i)) => Ok(Value::Int(i as i8 as i32)),
        ("Ljava/lang/Byte;", "J", Value::Int(i)) => Ok(Value::Long(i64::from(i as i8))),
        ("Ljava/lang/Byte;", "F", Value::Int(i)) => Ok(Value::Float(f32::from(i as i8))),
        ("Ljava/lang/Byte;", "D", Value::Int(i)) => Ok(Value::Double(f64::from(i as i8))),
        ("Ljava/lang/Short;", "S" | "I", Value::Int(i)) => Ok(Value::Int(i as i16 as i32)),
        ("Ljava/lang/Short;", "J", Value::Int(i)) => Ok(Value::Long(i64::from(i as i16))),
        ("Ljava/lang/Short;", "F", Value::Int(i)) => Ok(Value::Float(f32::from(i as i16))),
        ("Ljava/lang/Short;", "D", Value::Int(i)) => Ok(Value::Double(f64::from(i as i16))),
        ("Ljava/lang/Character;", "C" | "I", Value::Int(i)) => Ok(Value::Int(i as u16 as i32)),
        ("Ljava/lang/Character;", "J", Value::Int(i)) => Ok(Value::Long(i64::from(i as u16))),
        ("Ljava/lang/Character;", "F", Value::Int(i)) => Ok(Value::Float(f32::from(i as u16))),
        ("Ljava/lang/Character;", "D", Value::Int(i)) => Ok(Value::Double(f64::from(i as u16))),
        ("Ljava/lang/Integer;", "I", Value::Int(i)) => Ok(Value::Int(i)),
        ("Ljava/lang/Integer;", "J", Value::Int(i)) => Ok(Value::Long(i64::from(i))),
        ("Ljava/lang/Integer;", "F", Value::Int(i)) => Ok(Value::Float(i as f32)),
        ("Ljava/lang/Integer;", "D", Value::Int(i)) => Ok(Value::Double(f64::from(i))),
        ("Ljava/lang/Long;", "J", Value::Long(l)) => Ok(Value::Long(l)),
        ("Ljava/lang/Long;", "F", Value::Long(l)) => Ok(Value::Float(l as f32)),
        ("Ljava/lang/Long;", "D", Value::Long(l)) => Ok(Value::Double(l as f64)),
        ("Ljava/lang/Float;", "F", Value::Float(f)) => Ok(Value::Float(f)),
        ("Ljava/lang/Float;", "D", Value::Float(f)) => Ok(Value::Double(f64::from(f))),
        ("Ljava/lang/Double;", "D", Value::Double(d)) => Ok(Value::Double(d)),
        _ => Err(exc(
            "Ljava/lang/IllegalArgumentException;",
            format!("argument type mismatch: cannot unbox {cls} to {desc}"),
        )),
    }
}

fn wrapper_of(desc: &str) -> Option<&'static str> {
    Some(match desc {
        "Z" => "Ljava/lang/Boolean;",
        "B" => "Ljava/lang/Byte;",
        "S" => "Ljava/lang/Short;",
        "C" => "Ljava/lang/Character;",
        "I" => "Ljava/lang/Integer;",
        "J" => "Ljava/lang/Long;",
        "F" => "Ljava/lang/Float;",
        "D" => "Ljava/lang/Double;",
        _ => return None,
    })
}

fn wrap_target(vm: &mut Engine, e: VmExit) -> VmExit {
    match e {
        VmExit::Exception(t) => {
            let cause = match t.obj {
                Some(o) => Some(o),
                None => vm
                    .heap
                    .alloc_instance(t.class.clone(), Vec::new())
                    .ok()
                    .inspect(|o| {
                        if let Some(m) = &t.message {
                            if let Ok(s) = crate::intrinsics::alloc_string(vm, m.clone()) {
                                let _ = vm.heap.put_field(*o, "message", Value::Obj(s));
                            }
                        }
                    }),
            };
            let Some(cause) = cause else {
                return VmExit::Exception(t);
            };
            let Ok(ite) = vm.heap.alloc_instance(
                "Ljava/lang/reflect/InvocationTargetException;".into(),
                Vec::new(),
            ) else {
                return VmExit::Exception(t);
            };
            let _ = vm.heap.put_field(ite, "cause", Value::Obj(cause));
            let _ = vm.heap.put_field(ite, "rd_cause_set", Value::Int(1));
            VmExit::Exception(Throwable {
                class: "Ljava/lang/reflect/InvocationTargetException;".into(),
                message: None,
                obj: Some(ite),
            })
        }
        other => other,
    }
}

fn new_class_array(vm: &mut Engine, descs: &[String]) -> Result<Value, VmExit> {
    let a = vm.heap.alloc_array(ElemKind::Obj, descs.len(), CLASS)?;
    let mut vals = Vec::new();
    for d in descs {
        vals.push(Value::Obj(vm.class_object_for(d)?));
    }
    *vm.heap.array_elems_mut(a)? = vals;
    Ok(Value::Obj(a))
}

fn invoke_args(vm: &Engine, sig: &str, arr: Option<&Value>) -> Result<Vec<Value>, VmExit> {
    let pts = param_types(sig);
    let given: Vec<Value> = match arr {
        Some(Value::Obj(a)) => vm.heap.as_array_elems(*a)?.0.to_vec(),
        _ => Vec::new(),
    };
    if given.len() != pts.len() {
        return Err(exc(
            "Ljava/lang/IllegalArgumentException;",
            format!(
                "Wrong number of arguments; expected {}, got {}",
                pts.len(),
                given.len()
            ),
        ));
    }
    pts.iter()
        .zip(given.iter())
        .map(|(p, v)| unbox(vm, p, v))
        .collect()
}

/// Collect `desc` and its DEX superinterfaces once, in declaration order.
fn collect_interfaces(vm: &Engine, desc: &str, out: &mut Vec<String>) {
    if out.iter().any(|x| x == desc) {
        return;
    }
    out.push(desc.to_string());
    for sup in vm.cp.interfaces_of(desc) {
        collect_interfaces(vm, &sup, out);
    }
}

fn box_arg(vm: &mut Engine, desc: &str, v: &Value) -> Result<Value, VmExit> {
    match wrapper_of(desc) {
        Some(w) => Ok(Value::Obj(crate::boxes::box_value(vm, w, v.clone())?)),
        None => Ok(v.clone()),
    }
}

fn proxy_method_object(
    vm: &mut Engine,
    decl: &str,
    name: &str,
    sig: &str,
) -> Result<ObjRef, VmExit> {
    let m = vm.heap.alloc_instance(METHOD.to_string(), Vec::new())?;
    put_str(vm, m, "rd_decl", decl)?;
    put_str(vm, m, "rd_name", name)?;
    put_str(vm, m, "rd_sig", sig)?;
    Ok(m)
}

/// `Proxy.newProxyInstance(ClassLoader, Class[], InvocationHandler)`.
///
/// The generated proxy class is represented by an ordinary heap object whose
/// runtime class is `java.lang.Object` and whose special `rd_proxy_*` fields
/// carry the handler and interface descriptors. `Engine::invoke_instance`
/// recognizes those fields and forwards every proxy method to the handler, so
/// guest code sees a normal object implementing the requested interfaces.
pub(crate) fn new_proxy_instance(
    vm: &mut Engine,
    interfaces: Option<&Value>,
    handler: Option<&Value>,
) -> Result<Value, VmExit> {
    let Value::Obj(handler) = handler.cloned().unwrap_or(Value::Null) else {
        return Err(exc(
            "Ljava/lang/NullPointerException;",
            "InvocationHandler == null",
        ));
    };
    let mut ifaces = Vec::new();
    match interfaces {
        Some(Value::Obj(a)) => {
            let (elems, ..) = vm.heap.as_array_elems(*a)?;
            for v in elems.iter() {
                let Some(desc) = (match v {
                    Value::Obj(c) => class_desc(vm, *c),
                    _ => None,
                }) else {
                    return Err(exc(
                        "Ljava/lang/NullPointerException;",
                        "interfaces contains null",
                    ));
                };
                collect_interfaces(vm, &desc, &mut ifaces);
            }
        }
        _ => {
            return Err(exc(
                "Ljava/lang/IllegalArgumentException;",
                "interfaces == null",
            ))
        }
    }
    if ifaces.is_empty() {
        return Err(exc(
            "Ljava/lang/IllegalArgumentException;",
            "interfaces must contain at least one interface",
        ));
    }
    let iface_field = vm.heap.alloc_string(ifaces.join("\n"))?;
    let proxy = vm.heap.alloc_instance(
        "Ljava/lang/Object;".to_string(),
        vec![
            ("rd_proxy_handler".to_string(), Value::Obj(handler)),
            ("rd_proxy_ifaces".to_string(), Value::Obj(iface_field)),
        ],
    )?;
    Ok(Value::Obj(proxy))
}

/// `true` when `r` is a dynamic proxy implementing `target` (directly or via
/// a superinterface). The proxy's runtime class is `Object`, so the normal
/// classpath subtype check cannot see its interfaces; casts and
/// `Class.isInstance` consult this helper.
pub(crate) fn proxy_implements(vm: &Engine, r: ObjRef, target: &str) -> bool {
    let Ok(Value::Obj(iface_field)) = vm.heap.get_field(r, "rd_proxy_ifaces") else {
        return false;
    };
    let Ok(ifaces) = vm.heap.as_str(iface_field) else {
        return false;
    };
    ifaces
        .split('\n')
        .any(|iface| iface == target || vm.cp.is_subtype(iface, target))
}

/// Dispatch one method call on a proxy object to its `InvocationHandler`.
/// Returns `Ok(None)` when `recv` is not a proxy (or the method is not one of
/// the proxy's known methods), letting normal dispatch continue.
pub(crate) fn dispatch_proxy(
    vm: &mut Engine,
    name: &str,
    sig: &str,
    recv: ObjRef,
    args: &[Value],
) -> Result<Option<Value>, VmExit> {
    let Some(Value::Obj(handler)) = vm.heap.get_field(recv, "rd_proxy_handler").ok() else {
        return Ok(None);
    };
    let Some(ifaces) = str_field(vm, recv, "rd_proxy_ifaces") else {
        return Ok(None);
    };
    let is_object_method = matches!(
        (name, sig),
        ("equals", "(Ljava/lang/Object;)Z")
            | ("hashCode", "()I")
            | ("toString", "()Ljava/lang/String;")
    );
    let decl = if is_object_method {
        "Ljava/lang/Object;".to_string()
    } else {
        let mut found = None;
        for iface in ifaces.split('\n') {
            if find_sig(vm, iface, name, sig).is_some() {
                found = Some(iface.to_string());
                break;
            }
        }
        match found {
            Some(d) => d,
            None => return Ok(None),
        }
    };
    let method = proxy_method_object(vm, &decl, name, sig)?;
    let boxed = args
        .iter()
        .zip(param_types(sig).iter())
        .map(|(v, d)| box_arg(vm, d, v))
        .collect::<Result<Vec<_>, _>>()?;
    let a = vm
        .heap
        .alloc_array(ElemKind::Obj, boxed.len(), "Ljava/lang/Object;")?;
    *vm.heap.array_elems_mut(a)? = boxed;
    let res = vm.invoke_instance(
        handler,
        "invoke",
        "(Ljava/lang/Object;Ljava/lang/reflect/Method;[Ljava/lang/Object;)Ljava/lang/Object;",
        &[Value::Obj(recv), Value::Obj(method), Value::Obj(a)],
    )?;
    let ret = sig.rsplit_once(')').map_or("V", |(_, r)| r);
    if ret == "V" {
        Ok(Some(Value::Null))
    } else {
        // Dalvik consumers expect narrowed primitive bit patterns (notably
        // `boolean` from a boxed `Integer` returned by a handler).
        let v = match (ret, &res) {
            ("Z" | "B" | "S" | "C", Value::Obj(b))
                if vm.heap.class_of(*b).ok() == Some("Ljava/lang/Integer;") =>
            {
                let raw = vm.heap.get_field(*b, "value")?;
                Value::Int(crate::value::narrow_i32(raw.as_int()?, ret))
            }
            _ => unbox(vm, ret, &res)?,
        };
        Ok(Some(match ret {
            "Z" | "B" | "S" | "C" => Value::Int(crate::value::narrow_i32(v.as_int()?, ret)),
            _ => v,
        }))
    }
}

pub(crate) fn instance_intrinsic(
    vm: &mut Engine,
    mref_class: &str,
    name: &str,
    sig: &str,
    recv: ObjRef,
    args: &[Value],
) -> Result<Option<Value>, VmExit> {
    if mref_class == CLASS {
        return Ok(match (name, sig) {
            ("getMethod", "(Ljava/lang/String;[Ljava/lang/Class;)Ljava/lang/reflect/Method;")
            | (
                "getDeclaredMethod",
                "(Ljava/lang/String;[Ljava/lang/Class;)Ljava/lang/reflect/Method;",
            ) => {
                let Some(class) = class_desc(vm, recv) else {
                    return Ok(None);
                };
                let mname = match args.first() {
                    Some(Value::Obj(s)) => vm.heap.as_str(*s)?.to_string(),
                    _ => return Err(exc("Ljava/lang/NullPointerException;", "name == null")),
                };
                let params = params_desc(vm, args.get(1))?;
                let Some((decl, msig)) = lookup(vm, &class, &mname, &params, name == "getMethod")
                else {
                    let pretty = class
                        .trim_start_matches('L')
                        .trim_end_matches(';')
                        .replace('/', ".");
                    return Err(exc(
                        "Ljava/lang/NoSuchMethodException;",
                        format!("{pretty}.{mname} {params}"),
                    ));
                };
                let m = vm.heap.alloc_instance(METHOD.to_string(), Vec::new())?;
                put_str(vm, m, "rd_decl", &decl)?;
                put_str(vm, m, "rd_name", &mname)?;
                put_str(vm, m, "rd_sig", &msig)?;
                Some(Value::Obj(m))
            }
            ("getConstructors", "()[Ljava/lang/reflect/Constructor;")
            | ("getDeclaredConstructors", "()[Ljava/lang/reflect/Constructor;")
            | ("getMethods", "()[Ljava/lang/reflect/Method;")
            | ("getDeclaredMethods", "()[Ljava/lang/reflect/Method;") => {
                let Some(class) = class_desc(vm, recv) else {
                    return Ok(None);
                };
                let ctors = name.contains("Constructor");
                let public_only = !name.contains("Declared");
                // getMethods walks superclasses (public members are inherited);
                // the others look at the class itself only.
                let mut classes = vec![class.clone()];
                if name == "getMethods" {
                    let mut cur = vm.cp.superclass_of(&class);
                    while let Some(c) = cur {
                        if classes.len() > 32 {
                            break;
                        }
                        classes.push(c.clone());
                        cur = vm.cp.superclass_of(&c);
                    }
                }
                let mut seen = std::collections::HashSet::new();
                let mut found: Vec<(String, String, String)> = Vec::new();
                for c in &classes {
                    for (mname, proto, flags) in vm.cp.declared_methods(c) {
                        if mname == "<clinit>" || (mname == "<init>") != ctors {
                            continue;
                        }
                        // skip synthetic/bridge members, and non-public ones when asked
                        if flags & 0x1040 != 0 || (public_only && flags & 0x0001 == 0) {
                            continue;
                        }
                        if seen.insert((mname.clone(), proto.clone())) {
                            found.push((c.clone(), mname, proto));
                        }
                    }
                }
                if ctors && found.is_empty() && crate::classpath::host_class_known(&class) {
                    found.push((class.clone(), "<init>".into(), "()V".into()));
                }
                let elem = if ctors { CTOR } else { METHOD };
                let mut objs = Vec::new();
                for (decl, mname, proto) in &found {
                    let o = vm.heap.alloc_instance(elem.to_string(), Vec::new())?;
                    put_str(vm, o, "rd_decl", decl)?;
                    put_str(vm, o, "rd_name", mname)?;
                    put_str(vm, o, "rd_sig", proto)?;
                    objs.push(Value::Obj(o));
                }
                let a = vm.heap.alloc_array(ElemKind::Obj, objs.len(), elem)?;
                *vm.heap.array_elems_mut(a)? = objs;
                Some(Value::Obj(a))
            }
            ("getConstructor", "([Ljava/lang/Class;)Ljava/lang/reflect/Constructor;")
            | ("getDeclaredConstructor", "([Ljava/lang/Class;)Ljava/lang/reflect/Constructor;") => {
                let Some(class) = class_desc(vm, recv) else {
                    return Ok(None);
                };
                let params = params_desc(vm, args.first())?;
                let csig = format!("{params}V");
                let known = vm.cp.resolve_method(&class, "<init>", &csig).is_some()
                    || find_sig(vm, &class, "<init>", &params).is_some()
                    || (params == "()" && crate::classpath::host_class_known(&class));
                if !known {
                    let pretty = class
                        .trim_start_matches('L')
                        .trim_end_matches(';')
                        .replace('/', ".");
                    return Err(exc(
                        "Ljava/lang/NoSuchMethodException;",
                        format!("{pretty}.<init> {params}"),
                    ));
                }
                let c = vm.heap.alloc_instance(CTOR.to_string(), Vec::new())?;
                put_str(vm, c, "rd_decl", &class)?;
                put_str(vm, c, "rd_name", "<init>")?;
                put_str(vm, c, "rd_sig", &csig)?;
                Some(Value::Obj(c))
            }
            _ => None,
        });
    }
    if mref_class != METHOD
        && mref_class != CTOR
        && mref_class != "Ljava/lang/reflect/AccessibleObject;"
        && mref_class != "Ljava/lang/reflect/Executable;"
    {
        return Ok(None);
    }
    let (Some(decl), Some(mname), Some(msig)) = (
        str_field(vm, recv, "rd_decl"),
        str_field(vm, recv, "rd_name"),
        str_field(vm, recv, "rd_sig"),
    ) else {
        return Ok(None);
    };
    let ret = msig.rsplit_once(')').map_or("V", |(_, r)| r).to_string();
    if let Some(value) = crate::jannotations::method_intrinsic(vm, name, sig, recv, args)? {
        return Ok(Some(value));
    }
    Ok(Some(match (name, sig) {
        ("setAccessible", "(Z)V") => Value::Null,
        ("isAccessible", "()Z") => Value::Int(1),
        ("getName", "()Ljava/lang/String;") => {
            let n = if mname == "<init>" {
                decl.trim_start_matches('L')
                    .trim_end_matches(';')
                    .replace('/', ".")
            } else {
                mname
            };
            Value::Obj(crate::intrinsics::alloc_string(vm, n)?)
        }
        ("getDeclaringClass", "()Ljava/lang/Class;") => Value::Obj(vm.class_object_for(&decl)?),
        ("getReturnType", "()Ljava/lang/Class;") => Value::Obj(vm.class_object_for(&ret)?),
        ("getParameterTypes", "()[Ljava/lang/Class;") => new_class_array(vm, &param_types(&msig))?,
        ("getParameterCount", "()I") => Value::Int(param_types(&msig).len() as i32),
        ("getModifiers", "()I") => Value::Int(
            1 | if is_static(vm, &decl, &mname, &msig) == Some(true) {
                8
            } else {
                0
            },
        ),
        ("invoke", "(Ljava/lang/Object;[Ljava/lang/Object;)Ljava/lang/Object;") => {
            let call_args = invoke_args(vm, &msig, args.get(1))?;
            let target = match args.first() {
                Some(Value::Obj(r)) if is_static(vm, &decl, &mname, &msig) != Some(true) => {
                    Some(*r)
                }
                _ => None,
            };
            let res = match target {
                Some(r) => {
                    let recv_class = vm.heap.class_of(r)?.to_string();
                    if recv_class != decl
                        && !vm.cp.is_subtype(&recv_class, &decl)
                        && !proxy_implements(vm, r, &decl)
                    {
                        return Err(exc(
                            "Ljava/lang/IllegalArgumentException;",
                            format!("object {recv_class} is not an instance of {decl}"),
                        ));
                    }
                    vm.invoke_instance(r, &mname, &msig, &call_args)
                }
                None => {
                    if is_static(vm, &decl, &mname, &msig) == Some(false) {
                        return Err(exc(
                            "Ljava/lang/NullPointerException;",
                            "null receiver for instance method",
                        ));
                    }
                    vm.invoke_static(&decl, &mname, &msig, &call_args)
                }
            };
            let v = res.map_err(|e| wrap_target(vm, e))?;
            match wrapper_of(&ret) {
                _ if ret == "V" => Value::Null,
                Some(w) => Value::Obj(crate::boxes::box_value(vm, w, v)?),
                None => v,
            }
        }
        ("newInstance", "([Ljava/lang/Object;)Ljava/lang/Object;") => {
            let call_args = invoke_args(vm, &msig, args.first())?;
            vm.ensure_initialized(&decl)?;
            let r = vm.heap.alloc_instance(decl.clone(), Vec::new())?;
            vm.attach_host_state(&decl, r)?;
            vm.invoke_instance(r, "<init>", &msig, &call_args)
                .map_err(|e| wrap_target(vm, e))?;
            Value::Obj(r)
        }
        ("toString", "()Ljava/lang/String;") => {
            let s = format!("{decl}->{mname}{msig}");
            Value::Obj(crate::intrinsics::alloc_string(vm, s)?)
        }
        _ => return Ok(None),
    }))
}

#[cfg(test)]
mod tests {
    use super::param_types;

    #[test]
    fn splits_params() {
        assert_eq!(
            param_types("(I[JLjava/lang/String;[[Lx/Y;Z)V"),
            vec!["I", "[J", "Ljava/lang/String;", "[[Lx/Y;", "Z"]
        );
        assert!(param_types("()V").is_empty());
    }
}
