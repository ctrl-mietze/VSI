//! java.io character streams and in-memory byte streams.
//!
//! **Writers**: `StringWriter`, `OutputStreamWriter`, `BufferedWriter`,
//! `PrintWriter`, `FileWriter`.
//! - Text accumulates in the writer and is pushed to its sink on `flush`/
//!   `close`.
//! - Sinks: another Writer (`write(String)`), an OutputStream (bytes in the
//!   writer's charset, `write([B)`), or the StringWriter buffer.
//! - Sinks are called through normal virtual dispatch, so host streams
//!   (`FileOutputStream`, `ByteArrayOutputStream`) and DEX subclasses both
//!   work.
//! - PrintWriter: `print`/`println` for every primitive, String and Object,
//!   plus `printf`/`format`, `append`, `checkError`. It flushes on
//!   `println` when autoflush is set.
//!
//! **Readers**: `StringReader`, `InputStreamReader`, `BufferedReader`,
//! `FileReader`.
//! - The first read drains the source: bytes via `read([BII)` decoded in the
//!   reader's charset, or chars from an inner Reader.
//! - Then `read()`, `read([C[II])`, `readLine` (`\n`, `\r\n`, `\r`),
//!   `ready`, `skip`, `mark`/`reset`, `close`.
//!
//! **Byte streams**: `ByteArrayOutputStream` (`write*`, `toByteArray`,
//! `toString([charset])`, `size`, `reset`, `writeTo`) and
//! `ByteArrayInputStream` (`read*`, `available`, `skip`, `mark`/`reset`).
//!
//! **Abstract bases**: DEX subclasses of `Writer`/`Reader` get the base
//! constructors and the template methods (`Writer.write(String)` →
//! `write(char[],int,int)`, `Reader.read()` → `read(char[],int,int)`).

use std::collections::HashMap;

use crate::engine::Engine;
use crate::err::{Throwable, VmExit};
use crate::heap::{ElemKind, ObjRef};
use crate::value::Value;

const WRITER: &str = "Ljava/io/Writer;";
const READER: &str = "Ljava/io/Reader;";
const SW: &str = "Ljava/io/StringWriter;";
const OSW: &str = "Ljava/io/OutputStreamWriter;";
const BW: &str = "Ljava/io/BufferedWriter;";
const PW: &str = "Ljava/io/PrintWriter;";
const PS: &str = "Ljava/io/PrintStream;";
const FW: &str = "Ljava/io/FileWriter;";
const SR: &str = "Ljava/io/StringReader;";
const ISR: &str = "Ljava/io/InputStreamReader;";
const BR: &str = "Ljava/io/BufferedReader;";
const FR: &str = "Ljava/io/FileReader;";
const BAOS: &str = "Ljava/io/ByteArrayOutputStream;";
const OUTPUT_STREAM: &str = "Ljava/io/OutputStream;";
const INPUT_STREAM: &str = "Ljava/io/InputStream;";
const FILTER_OS: &str = "Ljava/io/FilterOutputStream;";
const BOS: &str = "Ljava/io/BufferedOutputStream;";
const BAIS: &str = "Ljava/io/ByteArrayInputStream;";
const BIS: &str = "Ljava/io/BufferedInputStream;";
const BIS_FIELD: &str = "rd$buffered_in_bytes";

const WRITERS: [&str; 6] = [SW, OSW, BW, PW, PS, FW];
const READERS: [&str; 4] = [SR, ISR, BR, FR];

const MAX_STREAM_UNITS: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone)]
enum Sink {
    Buffer,
    Writer(ObjRef),
    Stream(ObjRef, String),
}

#[derive(Debug, Clone)]
pub(crate) struct WState {
    sink: Sink,
    pending: Vec<u16>,
    /// StringWriter content (Sink::Buffer).
    text: Vec<u16>,
    autoflush: bool,
    closed: bool,
    /// Erro sinalizado para `checkError()` (JDK: PrintWriter/PrintStream não lançam, #366).
    error: bool,
}

#[derive(Debug, Clone)]
enum Source {
    Text,
    Reader(ObjRef),
    Stream(ObjRef, String),
}

#[derive(Debug, Clone)]
pub(crate) struct RState {
    source: Source,
    loaded: bool,
    chars: Vec<u16>,
    pos: usize,
    mark: usize,
    closed: bool,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct BState {
    bytes: Vec<u8>,
    pos: usize,
    mark: usize,
}

/// Estado de streams de `java.io` por engine (ADR 024, passo 2).
#[derive(Debug, Default)]
pub(crate) struct Tables {
    pub(crate) writers: HashMap<ObjRef, WState>,
    pub(crate) readers: HashMap<ObjRef, RState>,
    pub(crate) bytes: HashMap<ObjRef, BState>,
}

/// GC: objects that have state here (marking consults `gc_entry` only
/// for these).
pub(crate) fn gc_keys(t: &Tables, out: &mut Vec<ObjRef>) {
    out.extend(t.writers.keys().copied());
    out.extend(t.readers.keys().copied());
    out.extend(t.bytes.keys().copied());
}

/// GC ephemeron: state of a reachable object (holds heap refs).
pub(crate) fn gc_entry(t: &Tables, r: ObjRef, out: &mut impl std::fmt::Write) {
    if let Some(v) = t.writers.get(&r) {
        let _ = write!(out, "|{:?}", v.sink);
    }
    if let Some(v) = t.readers.get(&r) {
        let _ = write!(out, "|{:?}", v.source);
    }
}

/// GC: drop state of collected objects (slots are reused).
pub(crate) fn gc_purge(t: &mut Tables, alive: &dyn Fn(ObjRef) -> bool) {
    t.writers.retain(|k, _| alive(*k));
    t.readers.retain(|k, _| alive(*k));
    t.bytes.retain(|k, _| alive(*k));
}

fn exc(class: &str, msg: impl Into<String>) -> VmExit {
    VmExit::Exception(Throwable::new(class, msg))
}
fn jstr(vm: &mut Engine, s: impl Into<String>) -> Result<Value, VmExit> {
    Ok(Value::Obj(crate::intrinsics::alloc_string(vm, s.into())?))
}
fn int(args: &[Value], i: usize) -> i32 {
    args.get(i).and_then(|v| v.as_int().ok()).unwrap_or(0)
}
fn obj(args: &[Value], i: usize) -> Option<ObjRef> {
    match args.get(i) {
        Some(Value::Obj(r)) => Some(*r),
        _ => None,
    }
}
fn class_of(vm: &Engine, r: ObjRef) -> String {
    vm.heap.class_of(r).unwrap_or("").to_string()
}

/// Text of a char sequence / object argument (`null` → "null").
fn text_of(vm: &mut Engine, v: Option<&Value>) -> Result<String, VmExit> {
    Ok(match v {
        Some(Value::Obj(r)) => match vm.heap.as_str(*r) {
            Ok(s) => s.to_string(),
            Err(_) => crate::intrinsics::object_to_string(vm, *r)?,
        },
        _ => "null".to_string(),
    })
}

fn chars_of(vm: &Engine, v: Option<&Value>) -> Vec<u16> {
    match v {
        Some(Value::Obj(a)) => vm
            .heap
            .as_array_elems(*a)
            .map(|(e, _)| e.iter().map(|x| x.as_int().unwrap_or(0) as u16).collect())
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}
fn bytes_of(vm: &Engine, v: Option<&Value>) -> Vec<u8> {
    match v {
        Some(Value::Obj(a)) => vm
            .heap
            .as_array_elems(*a)
            .map(|(e, _)| e.iter().map(|x| x.as_int().unwrap_or(0) as u8).collect())
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}
fn require_char_array(vm: &Engine, v: Option<&Value>) -> Result<Vec<u16>, VmExit> {
    let Some(Value::Obj(a)) = v else {
        return Err(exc("Ljava/lang/NullPointerException;", "cbuf == null"));
    };
    if *a == 0 {
        return Err(exc("Ljava/lang/NullPointerException;", "cbuf == null"));
    }
    Ok(vm
        .heap
        .as_array_elems(*a)
        .map(|(e, _)| e.iter().map(|x| x.as_int().unwrap_or(0) as u16).collect())
        .unwrap_or_default())
}

fn require_byte_array(vm: &Engine, v: Option<&Value>) -> Result<Vec<u8>, VmExit> {
    let Some(Value::Obj(a)) = v else {
        return Err(exc("Ljava/lang/NullPointerException;", "b == null"));
    };
    if *a == 0 {
        return Err(exc("Ljava/lang/NullPointerException;", "b == null"));
    }
    Ok(vm
        .heap
        .as_array_elems(*a)
        .map(|(e, _)| e.iter().map(|x| x.as_int().unwrap_or(0) as u8).collect())
        .unwrap_or_default())
}

fn require_non_null_string(vm: &mut Engine, v: Option<&Value>) -> Result<String, VmExit> {
    let Some(Value::Obj(r)) = v else {
        return Err(exc("Ljava/lang/NullPointerException;", "str == null"));
    };
    if *r == 0 {
        return Err(exc("Ljava/lang/NullPointerException;", "str == null"));
    }
    match vm.heap.as_str(*r) {
        Ok(s) => Ok(s.to_string()),
        Err(_) => crate::intrinsics::object_to_string(vm, *r),
    }
}

fn check_offset_len(cap: usize, off: i32, len: i32) -> Result<(usize, usize), VmExit> {
    if off < 0 || len < 0 {
        return Err(exc(
            "Ljava/lang/IndexOutOfBoundsException;",
            format!("offset {off}, count {len}, length {cap}"),
        ));
    }
    let (uoff, ulen) = (off as usize, len as usize);
    let end = uoff.checked_add(ulen).ok_or_else(|| {
        exc(
            "Ljava/lang/IndexOutOfBoundsException;",
            format!("offset {off}, count {len}, length {cap}"),
        )
    })?;
    if end > cap {
        return Err(exc(
            "Ljava/lang/IndexOutOfBoundsException;",
            format!("offset {off}, count {len}, length {cap}"),
        ));
    }
    Ok((uoff, ulen))
}

fn check_start_end(cap: usize, start: i32, end: i32) -> Result<(usize, usize), VmExit> {
    if start < 0 || end < start || (end as usize) > cap {
        return Err(exc(
            "Ljava/lang/IndexOutOfBoundsException;",
            format!("start {start}, end {end}, length {cap}"),
        ));
    }
    Ok((start as usize, end as usize))
}

fn slice<T: Clone>(all: &[T], off: i32, len: i32) -> Result<Vec<T>, VmExit> {
    let (uoff, ulen) = check_offset_len(all.len(), off, len)?;
    Ok(all[uoff..uoff + ulen].to_vec())
}

/// `ByteArrayInputStream(buf, off, len)` na JDK: `count = min(off + len, buf.length)`,
/// sem exceção por estouro (#366). Offsets negativos continuam IOOBE.
fn clamp_slice<T: Clone>(all: &[T], off: i32, len: i32) -> Result<Vec<T>, VmExit> {
    if off < 0 || len < 0 {
        return slice(all, off, len);
    }
    let start = (off as usize).min(all.len());
    let end = (off as usize).saturating_add(len as usize).min(all.len());
    Ok(all[start..end].to_vec())
}

/// Value printed by `print(x)` for the parameter type in `sig`, as UTF-16 units
/// so surrogate `char` arguments survive paired `print(char)` calls.
fn print_units(vm: &mut Engine, sig: &str, v: Option<&Value>) -> Result<Vec<u16>, VmExit> {
    let p = sig.trim_start_matches('(').split(')').next().unwrap_or("");
    Ok(match (p, v) {
        ("Z", Some(v)) => (v.as_int().unwrap_or(0) != 0)
            .to_string()
            .encode_utf16()
            .collect(),
        ("C", Some(v)) => vec![(v.as_int().unwrap_or(0) as u32 & 0xffff) as u16],
        ("I", Some(v)) => v.as_int().unwrap_or(0).to_string().encode_utf16().collect(),
        ("J", Some(Value::Long(l))) => l.to_string().encode_utf16().collect(),
        ("F", Some(Value::Float(f))) => crate::numerics::java_double_to_string(*f as f64, true)
            .encode_utf16()
            .collect(),
        ("D", Some(Value::Double(d))) => crate::numerics::java_double_to_string(*d, false)
            .encode_utf16()
            .collect(),
        ("[C", v) => require_char_array(vm, v)?,
        ("", _) => Vec::new(),
        (_, v) => text_of(vm, v)?.encode_utf16().collect(),
    })
}

// ── writers ─────────────────────────────────────────────────────────────

fn wput(vm: &mut Engine, r: ObjRef, st: WState) {
    vm.fw.io_chars.writers.insert(r, st);
}
/// Leitura sem clonar o estado (o `text` pode ser grande). #366: clonar a cada
/// `write` tornava a escrita O(N^2).
fn wview<R>(vm: &Engine, r: ObjRef, f: impl FnOnce(&WState) -> R) -> Option<R> {
    vm.fw.io_chars.writers.get(&r).map(f)
}
/// Mutação in-place do estado (sem clone e sem reinserir).
fn wmod<R>(vm: &mut Engine, r: ObjRef, f: impl FnOnce(&mut WState) -> R) -> Option<R> {
    vm.fw.io_chars.writers.get_mut(&r).map(f)
}

fn flush_writer(
    vm: &mut Engine,
    recv: ObjRef,
    close: bool,
    hold_trailing_high: bool,
) -> Result<(), VmExit> {
    let Some((sink, data)) = wmod(vm, recv, |st| {
        let units = if !close
            && hold_trailing_high
            && st
                .pending
                .last()
                .is_some_and(|u| (0xD800..=0xDBFF).contains(u))
        {
            let keep = st.pending.pop();
            let taken = std::mem::take(&mut st.pending);
            if let Some(hi) = keep {
                st.pending.push(hi);
            }
            taken
        } else {
            std::mem::take(&mut st.pending)
        };
        let data = String::from_utf16_lossy(&units);
        if close {
            st.closed = true;
        }
        (st.sink.clone(), data)
    }) else {
        return Ok(());
    };
    match &sink {
        Sink::Buffer => {}
        Sink::Writer(w) => {
            if !data.is_empty() {
                let s = jstr(vm, data)?;
                vm.invoke_instance(*w, "write", "(Ljava/lang/String;)V", &[s])?;
            }
            vm.invoke_instance(*w, if close { "close" } else { "flush" }, "()V", &[])?;
        }
        Sink::Stream(os, cs) => {
            if !data.is_empty() {
                let b = crate::jlstring::byte_array(vm, &crate::jlstring::encode(&data, cs))?;
                vm.invoke_instance(*os, "write", "([B)V", &[b])?;
            }
            vm.invoke_instance(*os, if close { "close" } else { "flush" }, "()V", &[])?;
        }
    }
    Ok(())
}

fn write_units(vm: &mut Engine, recv: ObjRef, units: &[u16]) -> Result<(), VmExit> {
    let (used, budget) = (vm.heap.used(), vm.heap.budget());
    let res = wmod(vm, recv, |st| {
        if st.closed {
            // JDK: escrita após close() não lança; vira checkError() (#366).
            st.error = true;
            return Ok(());
        }
        // O buffer vive no host (u16). Cobrar o tamanho resultante contra o
        // orçamento do heap antes de crescer, como em SpannableStringBuilder (#366).
        let is_buffer = matches!(st.sink, Sink::Buffer);
        let cur = if is_buffer {
            st.text.len()
        } else {
            st.pending.len()
        };
        let cost = (cur + units.len()).saturating_mul(2).saturating_add(32);
        if used.saturating_add(cost) > budget {
            return Err(exc(
                "Ljava/lang/OutOfMemoryError;",
                format!("writer buffer of {cost} bytes exceeds heap of {budget} bytes"),
            ));
        }
        if is_buffer {
            st.text.extend_from_slice(units);
        } else {
            st.pending.extend_from_slice(units);
        }
        Ok(())
    });
    res.unwrap_or(Ok(()))
}

fn write_text(vm: &mut Engine, recv: ObjRef, s: &str) -> Result<(), VmExit> {
    let units: Vec<u16> = s.encode_utf16().collect();
    write_units(vm, recv, &units)
}

/// Sink for a writer constructor's first argument.
fn sink_for(vm: &mut Engine, class: &str, args: &[Value], sig: &str) -> Result<Sink, VmExit> {
    let charset = || -> Option<usize> {
        sig.contains("Charset;")
            .then_some(1)
            .or(sig.contains("String;)").then_some(1))
    };
    match class {
        SW => Ok(Sink::Buffer),
        FW => {
            if obj(args, 0).is_none() {
                return Err(exc("Ljava/lang/NullPointerException;", "file == null"));
            }
            // FileWriter(File|String[, boolean append | Charset[, boolean]])
            let fos = vm
                .heap
                .alloc_instance("Ljava/io/FileOutputStream;".to_string(), Vec::new())
                .map_err(crate::err::oom_throwable)?;
            let append = args.iter().skip(1).any(|a| matches!(a, Value::Int(1)));
            let ctor_sig = if sig.starts_with("(Ljava/io/File;") {
                "(Ljava/io/File;Z)V"
            } else {
                "(Ljava/lang/String;Z)V"
            };
            crate::jfile::instance_intrinsic(
                vm,
                "Ljava/io/FileOutputStream;",
                "<init>",
                ctor_sig,
                fos,
                &[
                    args.first().cloned().unwrap_or(Value::Null),
                    Value::Int(append as i32),
                ],
            )?;
            Ok(Sink::Stream(fos, "UTF-8".into()))
        }
        _ => {
            let Some(target) = obj(args, 0) else {
                return Err(exc("Ljava/lang/NullPointerException;", "out == null"));
            };
            if vm.cp.is_subtype(&class_of(vm, target), WRITER)
                || WRITERS.contains(&class_of(vm, target).as_str())
            {
                Ok(Sink::Writer(target))
            } else if vm.heap.as_str(target).is_ok() || class_of(vm, target) == "Ljava/io/File;" {
                // PrintWriter(String fileName | File)
                let fos = vm
                    .heap
                    .alloc_instance("Ljava/io/FileOutputStream;".to_string(), Vec::new())
                    .map_err(crate::err::oom_throwable)?;
                let ctor_sig = if class_of(vm, target) == "Ljava/io/File;" {
                    "(Ljava/io/File;)V"
                } else {
                    "(Ljava/lang/String;)V"
                };
                crate::jfile::instance_intrinsic(
                    vm,
                    "Ljava/io/FileOutputStream;",
                    "<init>",
                    ctor_sig,
                    fos,
                    &[Value::Obj(target)],
                )?;
                Ok(Sink::Stream(fos, "UTF-8".into()))
            } else {
                let cs = match charset() {
                    Some(i) if class == OSW => crate::jlstring::charset_name(vm, args.get(i))?,
                    _ => "UTF-8".into(),
                };
                Ok(Sink::Stream(target, cs))
            }
        }
    }
}

fn writer(
    vm: &mut Engine,
    class: &str,
    name: &str,
    sig: &str,
    recv: ObjRef,
    args: &[Value],
) -> Result<Option<Value>, VmExit> {
    if name == "<init>" {
        let sink = sink_for(vm, class, args, sig)?;
        let autoflush = matches!(class, PW | PS)
            && sig.contains("Z)V")
            && args.iter().any(|a| matches!(a, Value::Int(1)));
        wput(
            vm,
            recv,
            WState {
                sink,
                pending: Vec::new(),
                text: Vec::new(),
                autoflush,
                closed: false,
                error: false,
            },
        );
        return Ok(Some(Value::Null));
    }
    if wview(vm, recv, |_| ()).is_none() {
        return Ok(None);
    }
    let ret_self = sig.ends_with(")Ljava/io/Writer;")
        || sig.ends_with(")Ljava/io/PrintWriter;")
        || sig.ends_with(")Ljava/io/PrintStream;")
        || sig.ends_with(")Ljava/io/StringWriter;")
        || sig.ends_with(")Ljava/lang/Appendable;");
    let out = match name {
        "write" if class == PS && (sig == "([B)V" || sig == "([BII)V") => {
            let raw = if sig == "([B)V" {
                require_byte_array(vm, args.first())?
            } else {
                let all = require_byte_array(vm, args.first())?;
                slice(&all, int(args, 1), int(args, 2))?
            };
            flush_writer(vm, recv, false, false)?;
            if let Some(os) = wview(vm, recv, |w| match (&w.sink, w.closed) {
                (Sink::Stream(os, _), false) => Some(*os),
                _ => None,
            })
            .flatten()
            {
                let b = crate::jlstring::byte_array(vm, &raw)?;
                vm.invoke_instance(os, "write", "([B)V", &[b])?;
                vm.invoke_instance(os, "flush", "()V", &[])?;
            }
            Value::Null
        }
        "writeBytes" if class == PS => {
            let raw = require_byte_array(vm, args.first())?;
            flush_writer(vm, recv, false, false)?;
            if let Some(os) = wview(vm, recv, |w| match (&w.sink, w.closed) {
                (Sink::Stream(os, _), false) => Some(*os),
                _ => None,
            })
            .flatten()
            {
                let b = crate::jlstring::byte_array(vm, &raw)?;
                vm.invoke_instance(os, "write", "([B)V", &[b])?;
                vm.invoke_instance(os, "flush", "()V", &[])?;
            }
            Value::Null
        }
        "write" => {
            let units: Vec<u16> = match sig {
                "(I)V" => vec![(int(args, 0) as u32 & 0xffff) as u16],
                "([C)V" => require_char_array(vm, args.first())?,
                "([CII)V" => {
                    let all = require_char_array(vm, args.first())?;
                    slice(&all, int(args, 1), int(args, 2))?
                }
                "(Ljava/lang/String;II)V" => {
                    let u: Vec<u16> = require_non_null_string(vm, args.first())?
                        .encode_utf16()
                        .collect();
                    slice(&u, int(args, 1), int(args, 2))?
                }
                _ => require_non_null_string(vm, args.first())?
                    .encode_utf16()
                    .collect(),
            };
            write_units(vm, recv, &units)?;
            Value::Null
        }
        "append" => {
            let units: Vec<u16> = match sig {
                "(C)Ljava/io/Writer;"
                | "(C)Ljava/io/PrintWriter;"
                | "(C)Ljava/io/PrintStream;"
                | "(C)Ljava/io/StringWriter;"
                | "(C)Ljava/lang/Appendable;" => vec![(int(args, 0) as u32 & 0xffff) as u16],
                _ if args.len() == 3 => {
                    let u: Vec<u16> = text_of(vm, args.first())?.encode_utf16().collect();
                    let (a, b) = check_start_end(u.len(), int(args, 1), int(args, 2))?;
                    u[a..b].to_vec()
                }
                _ => text_of(vm, args.first())?.encode_utf16().collect(),
            };
            write_units(vm, recv, &units)?;
            Value::Obj(recv)
        }
        "print" | "println" => {
            let mut units = print_units(vm, sig, args.first())?;
            if name == "println" {
                units.push(b'\n' as u16);
            }
            write_units(vm, recv, &units)?;
            Value::Null
        }
        "printf" | "format" => {
            // printf(String, Object[]) or printf(Locale, String, Object[])
            let (fi, ai) = if sig.starts_with("(Ljava/util/Locale;") {
                (1, 2)
            } else {
                (0, 1)
            };
            let fmt = require_non_null_string(vm, args.get(fi))?;
            let fargs: Vec<Value> = match args.get(ai) {
                Some(Value::Obj(a)) => vm
                    .heap
                    .as_array_elems(*a)
                    .map(|(e, _)| e.to_vec())
                    .unwrap_or_default(),
                _ => Vec::new(),
            };
            let s = crate::jlstring::java_format(vm, &fmt, &fargs, ('.', ','))?;
            write_text(vm, recv, &s)?;
            Value::Obj(recv)
        }
        "newLine" => {
            write_text(vm, recv, "\n")?;
            Value::Null
        }
        "flush" => {
            flush_writer(vm, recv, false, false)?;
            Value::Null
        }
        "close" => {
            if class != SW && !wview(vm, recv, |w| w.closed).unwrap_or(false) {
                flush_writer(vm, recv, true, false)?;
            }
            Value::Null
        }
        "checkError" => {
            flush_writer(vm, recv, false, false)?;
            Value::Int(wview(vm, recv, |w| w.error).unwrap_or(false) as i32)
        }
        "toString" if class == SW => {
            let t = wview(vm, recv, |w| String::from_utf16_lossy(&w.text)).unwrap_or_default();
            jstr(vm, t)?
        }
        "getBuffer" if class == SW => {
            let t = wview(vm, recv, |w| String::from_utf16_lossy(&w.text)).unwrap_or_default();
            let sb = vm
                .heap
                .alloc_instance("Ljava/lang/StringBuffer;".to_string(), Vec::new())
                .map_err(crate::err::oom_throwable)?;
            let s_val = jstr(vm, t)?;
            let _ = crate::intrinsics::call_instance_intrinsic_mref(
                vm,
                "Ljava/lang/StringBuffer;",
                "Ljava/lang/StringBuffer;",
                "<init>",
                "(Ljava/lang/String;)V",
                sb,
                &[s_val],
            )?;
            Value::Obj(sb)
        }
        "getEncoding" => match wview(vm, recv, |w| w.sink.clone()) {
            Some(Sink::Stream(_, cs)) => jstr(vm, cs.replace('-', ""))?,
            _ => Value::Null,
        },
        _ => return Ok(None),
    };
    let stream_write = class == PS
        && matches!(
            name,
            "write" | "append" | "print" | "println" | "printf" | "format" | "newLine"
        )
        && !matches!(sig, "([B)V" | "([BII)V");
    let printwriter_autoflush =
        class == PW && name == "println" && wview(vm, recv, |w| w.autoflush).unwrap_or(false);
    if stream_write || printwriter_autoflush {
        flush_writer(vm, recv, false, name != "println" && name != "newLine")?;
    }
    Ok(Some(if ret_self && matches!(out, Value::Null) {
        Value::Obj(recv)
    } else {
        out
    }))
}

// ── readers ─────────────────────────────────────────────────────────────

fn rget(vm: &Engine, r: ObjRef) -> Option<RState> {
    vm.fw.io_chars.readers.get(&r).cloned()
}
fn rput(vm: &mut Engine, r: ObjRef, st: RState) {
    vm.fw.io_chars.readers.insert(r, st);
}

/// Maximum depth of nested host `Reader` wrappers drained by `load`.
const MAX_READER_CHAIN_DEPTH: usize = 64;

/// Drains the reader's source into `chars` on first use.
fn load(vm: &mut Engine, recv: ObjRef) -> Result<RState, VmExit> {
    let mut visited = Vec::new();
    load_depth(vm, recv, &mut visited)
}

fn load_depth(vm: &mut Engine, recv: ObjRef, visited: &mut Vec<ObjRef>) -> Result<RState, VmExit> {
    if visited.contains(&recv) {
        return Err(exc("Ljava/io/IOException;", "Cyclic Reader chain"));
    }
    if visited.len() >= MAX_READER_CHAIN_DEPTH {
        return Err(exc(
            "Ljava/io/IOException;",
            "Reader chain exceeds maximum nesting depth",
        ));
    }
    visited.push(recv);
    let mut st =
        rget(vm, recv).ok_or_else(|| exc("Ljava/io/IOException;", "reader not initialised"))?;
    if st.closed {
        return Err(exc("Ljava/io/IOException;", "Stream closed"));
    }
    if st.loaded {
        return Ok(st);
    }
    match st.source.clone() {
        Source::Text => {}
        Source::Reader(inner) => {
            if rget(vm, inner).is_some() {
                let ist = load_depth(vm, inner, visited)?;
                st.chars = ist.chars[ist.pos..].to_vec();
                let mut ist2 = ist;
                ist2.pos = ist2.chars.len();
                rput(vm, inner, ist2);
            } else {
                // DEX Reader: pull through read(char[],int,int) reusing one buffer.
                let arr = vm
                    .heap
                    .alloc_array_zeroed(ElemKind::Int, 4096, "[C")
                    .map_err(crate::err::oom_throwable)?;
                loop {
                    let n = vm
                        .invoke_instance(
                            inner,
                            "read",
                            "([CII)I",
                            &[Value::Obj(arr), Value::Int(0), Value::Int(4096)],
                        )?
                        .as_int()
                        .unwrap_or(-1);
                    if n <= 0 {
                        break;
                    }
                    let got = chars_of(vm, Some(&Value::Obj(arr)));
                    let take = (n as usize).min(got.len());
                    if st
                        .chars
                        .len()
                        .checked_add(take)
                        .is_none_or(|total| total > MAX_STREAM_UNITS)
                    {
                        return Err(exc(
                            "Ljava/io/IOException;",
                            "Reader stream exceeds maximum buffered length",
                        ));
                    }
                    st.chars.extend_from_slice(&got[..take]);
                    if let Ok(elems) = vm.heap.array_elems_mut(arr) {
                        for slot in elems.iter_mut().take(take) {
                            *slot = Value::Int(0);
                        }
                    }
                }
            }
        }
        Source::Stream(is, cs) => {
            let mut bytes = Vec::new();
            let arr = vm
                .heap
                .alloc_array_zeroed(ElemKind::Int, 8192, "[B")
                .map_err(crate::err::oom_throwable)?;
            loop {
                let n = vm
                    .invoke_instance(
                        is,
                        "read",
                        "([BII)I",
                        &[Value::Obj(arr), Value::Int(0), Value::Int(8192)],
                    )?
                    .as_int()
                    .unwrap_or(-1);
                if n <= 0 {
                    break;
                }
                let got = bytes_of(vm, Some(&Value::Obj(arr)));
                let take = (n as usize).min(got.len());
                if bytes
                    .len()
                    .checked_add(take)
                    .is_none_or(|total| total > MAX_STREAM_UNITS)
                {
                    return Err(exc(
                        "Ljava/io/IOException;",
                        "InputStream exceeds maximum buffered length",
                    ));
                }
                bytes.extend_from_slice(&got[..take]);
                if let Ok(elems) = vm.heap.array_elems_mut(arr) {
                    for slot in elems.iter_mut().take(take) {
                        *slot = Value::Int(0);
                    }
                }
            }
            st.chars = crate::jlstring::decode(&bytes, &cs)
                .encode_utf16()
                .collect();
        }
    }
    st.loaded = true;
    rput(vm, recv, st.clone());
    Ok(st)
}

fn reader(
    vm: &mut Engine,
    class: &str,
    name: &str,
    sig: &str,
    recv: ObjRef,
    args: &[Value],
) -> Result<Option<Value>, VmExit> {
    if name == "<init>" {
        let source = match class {
            SR => Source::Text,
            FR => {
                if obj(args, 0).is_none() {
                    return Err(exc("Ljava/lang/NullPointerException;", "file == null"));
                }
                let fis = vm
                    .heap
                    .alloc_instance("Ljava/io/FileInputStream;".to_string(), Vec::new())
                    .map_err(crate::err::oom_throwable)?;
                let ctor_sig = if sig.starts_with("(Ljava/io/File;") {
                    "(Ljava/io/File;)V"
                } else {
                    "(Ljava/lang/String;)V"
                };
                crate::jfile::instance_intrinsic(
                    vm,
                    "Ljava/io/FileInputStream;",
                    "<init>",
                    ctor_sig,
                    fis,
                    &[args.first().cloned().unwrap_or(Value::Null)],
                )?;
                Source::Stream(fis, "UTF-8".into())
            }
            _ => {
                let Some(src) = obj(args, 0) else {
                    return Err(exc("Ljava/lang/NullPointerException;", "in == null"));
                };
                let sc = class_of(vm, src);
                if class == BR || READERS.contains(&sc.as_str()) || vm.cp.is_subtype(&sc, READER) {
                    Source::Reader(src)
                } else {
                    let cs = if args.len() > 1 {
                        crate::jlstring::charset_name(vm, args.get(1))?
                    } else {
                        "UTF-8".into()
                    };
                    Source::Stream(src, cs)
                }
            }
        };
        let (chars, loaded) = match source {
            Source::Text => (
                require_non_null_string(vm, args.first())?
                    .encode_utf16()
                    .collect(),
                true,
            ),
            _ => (Vec::new(), false),
        };
        rput(
            vm,
            recv,
            RState {
                source,
                loaded,
                chars,
                pos: 0,
                mark: 0,
                closed: false,
            },
        );
        return Ok(Some(Value::Null));
    }
    if rget(vm, recv).is_none() {
        return Ok(None);
    }
    if name == "close" {
        if let Some(mut st) = rget(vm, recv) {
            if !st.closed {
                st.closed = true;
                let src = st.source.clone();
                rput(vm, recv, st);
                match src {
                    Source::Reader(r) | Source::Stream(r, _) => {
                        vm.invoke_instance(r, "close", "()V", &[])?;
                    }
                    Source::Text => {}
                }
            }
        }
        return Ok(Some(Value::Null));
    }
    if name == "markSupported" {
        return Ok(Some(Value::Int(1)));
    }
    if name == "getEncoding" {
        return match rget(vm, recv) {
            Some(st) if !st.closed => match st.source {
                Source::Stream(_, cs) => Ok(Some(jstr(vm, cs.replace('-', ""))?)),
                _ => Ok(Some(Value::Null)),
            },
            _ => Ok(Some(Value::Null)),
        };
    }
    let mut st = load(vm, recv)?;
    let n = st.chars.len();
    let out = match (name, sig) {
        ("read", "()I") => {
            if st.pos < n {
                st.pos += 1;
                Value::Int(st.chars[st.pos - 1] as i32)
            } else {
                Value::Int(-1)
            }
        }
        ("read", "([C)I") | ("read", "([CII)I") => {
            let Some(arr) = obj(args, 0) else {
                return Err(exc("Ljava/lang/NullPointerException;", "cbuf"));
            };
            let cap = vm
                .heap
                .as_array_elems(arr)
                .map(|(e, _)| e.len())
                .unwrap_or(0);
            let (off, len) = if sig == "([C)I" {
                (0, cap)
            } else {
                check_offset_len(cap, int(args, 1), int(args, 2))?
            };
            if len == 0 {
                Value::Int(0)
            } else if st.pos >= n {
                Value::Int(-1)
            } else {
                let k = len.min(n - st.pos);
                let elems = vm
                    .heap
                    .array_elems_mut(arr)
                    .map_err(|e| crate::err::vm_error("VM_TYPE_ERROR", e))?;
                for i in 0..k {
                    elems[off + i] = Value::Int(st.chars[st.pos + i] as i32);
                }
                st.pos += k;
                Value::Int(k as i32)
            }
        }
        ("readLine", _) => {
            if st.pos >= n {
                Value::Null
            } else {
                let start = st.pos;
                while st.pos < n
                    && st.chars[st.pos] != b'\n' as u16
                    && st.chars[st.pos] != b'\r' as u16
                {
                    st.pos += 1;
                }
                let line = String::from_utf16_lossy(&st.chars[start..st.pos]);
                if st.pos < n && st.chars[st.pos] == b'\r' as u16 {
                    st.pos += 1;
                }
                if st.pos < n
                    && st.chars[st.pos] == b'\n' as u16
                    && (st.pos == 0 || st.chars[st.pos - 1] != b'\n' as u16 || st.pos == start)
                {
                    st.pos += 1;
                }
                jstr(vm, line)?
            }
        }
        ("ready", _) => Value::Int((st.pos < n) as i32),
        ("skip", _) => {
            let want = match args.first() {
                Some(Value::Long(l)) => *l,
                _ => 0,
            };
            if want < 0 {
                return Err(exc(
                    "Ljava/lang/IllegalArgumentException;",
                    "skip value is negative",
                ));
            }
            let k = (want as usize).min(n - st.pos);
            st.pos += k;
            Value::Long(k as i64)
        }
        ("mark", _) => {
            if int(args, 0) < 0 {
                return Err(exc(
                    "Ljava/lang/IllegalArgumentException;",
                    "Read-ahead limit < 0",
                ));
            }
            st.mark = st.pos;
            Value::Null
        }
        ("reset", _) => {
            st.pos = st.mark;
            Value::Null
        }
        _ => return Ok(None),
    };
    rput(vm, recv, st);
    Ok(Some(out))
}

// ── byte array streams ──────────────────────────────────────────────────

/// A host `ByteArrayInputStream` over `bytes` (raw resources, assets).
pub(crate) fn new_byte_input_stream(vm: &mut Engine, bytes: Vec<u8>) -> Result<Value, VmExit> {
    let r = vm.heap.alloc_instance(BAIS.to_string(), Vec::new())?;

    vm.fw.io_chars.bytes.insert(
        r,
        BState {
            bytes,
            pos: 0,
            mark: 0,
        },
    );
    Ok(Value::Obj(r))
}

/// Acrescenta `data` ao buffer do BAOS in place. O buffer vive no host, então
/// o crescimento é cobrado contra `heap_budget` antes (mesma regra de #369/#366).
fn baos_append(vm: &mut Engine, recv: ObjRef, data: &[u8]) -> Result<(), VmExit> {
    let (used, budget) = (vm.heap.used(), vm.heap.budget());
    {
        let Some(st) = vm.fw.io_chars.bytes.get_mut(&recv) else {
            return Ok(());
        };
        let cost = st.bytes.len().saturating_add(data.len()).saturating_add(32);
        if used.saturating_add(cost) > budget {
            return Err(exc(
                "Ljava/lang/OutOfMemoryError;",
                format!("ByteArrayOutputStream of {cost} bytes exceeds heap of {budget} bytes"),
            ));
        }
        st.bytes.extend_from_slice(data);
        Ok(())
    }
}

fn bytes_stream(
    vm: &mut Engine,
    class: &str,
    name: &str,
    sig: &str,
    recv: ObjRef,
    args: &[Value],
) -> Result<Option<Value>, VmExit> {
    if name == "<init>" {
        if class == BAOS && args.len() == 1 && int(args, 0) < 0 {
            return Err(exc(
                "Ljava/lang/IllegalArgumentException;",
                format!("Negative initial size: {}", int(args, 0)),
            ));
        }
        let st = if class == BAIS {
            let all = require_byte_array(vm, args.first())?;
            let bytes = if args.len() == 3 {
                clamp_slice(&all, int(args, 1), int(args, 2))?
            } else {
                all
            };
            BState {
                bytes,
                pos: 0,
                mark: 0,
            }
        } else {
            BState::default()
        };
        vm.fw.io_chars.bytes.insert(recv, st);
        return Ok(Some(Value::Null));
    }
    // BAOS: escritas e `size()` mexem no buffer in place. Clonar o buffer a cada
    // chamada tornava N escritas O(N^2) (#366).
    if class == BAOS {
        match (name, sig) {
            ("write", "(I)V")
            | ("write", "([B)V")
            | ("write", "([BII)V")
            | ("writeBytes", "([B)V") => {
                let data: Vec<u8> = match sig {
                    "(I)V" => vec![int(args, 0) as u8],
                    "([BII)V" => {
                        let all = require_byte_array(vm, args.first())?;
                        slice(&all, int(args, 1), int(args, 2))?
                    }
                    _ => require_byte_array(vm, args.first())?,
                };
                baos_append(vm, recv, &data)?;
                return Ok(Some(Value::Null));
            }
            ("size", _) => {
                if let Some(n) = vm.fw.io_chars.bytes.get(&recv).map(|s| s.bytes.len()) {
                    return Ok(Some(Value::Int(n as i32)));
                }
            }
            _ => {}
        }
    }
    let Some(mut st) = vm.fw.io_chars.bytes.get(&recv).cloned() else {
        return Ok(None);
    };
    let n = st.bytes.len();
    let out = match (class, name) {
        (BAOS, "toByteArray") => crate::jlstring::byte_array(vm, &st.bytes)?,
        (BAOS, "toString") => {
            let cs = if args.is_empty() {
                "UTF-8".to_string()
            } else {
                crate::jlstring::charset_name(vm, args.first())?
            };
            jstr(vm, crate::jlstring::decode(&st.bytes, &cs))?
        }
        (BAOS, "size") => Value::Int(n as i32),
        (BAOS, "reset") => {
            st.bytes.clear();
            Value::Null
        }
        (BAOS, "writeTo") => {
            let Some(os) = obj(args, 0) else {
                return Err(exc("Ljava/lang/NullPointerException;", "out"));
            };
            let b = crate::jlstring::byte_array(vm, &st.bytes)?;
            vm.invoke_instance(os, "write", "([B)V", &[b])?;
            Value::Null
        }
        (_, "flush" | "close") => Value::Null,
        (BAIS, "read") => {
            if sig == "()I" {
                if st.pos < n {
                    st.pos += 1;
                    Value::Int(st.bytes[st.pos - 1] as i32)
                } else {
                    Value::Int(-1)
                }
            } else {
                let Some(arr) = obj(args, 0) else {
                    return Err(exc("Ljava/lang/NullPointerException;", "b"));
                };
                let cap = vm
                    .heap
                    .as_array_elems(arr)
                    .map(|(e, _)| e.len())
                    .unwrap_or(0);
                let (off, len) = if sig == "([B)I" {
                    (0, cap)
                } else {
                    check_offset_len(cap, int(args, 1), int(args, 2))?
                };
                if len == 0 {
                    Value::Int(0)
                } else if st.pos >= n {
                    Value::Int(-1)
                } else {
                    let k = len.min(n - st.pos);
                    let elems = vm
                        .heap
                        .array_elems_mut(arr)
                        .map_err(|e| crate::err::vm_error("VM_TYPE_ERROR", e))?;
                    for i in 0..k {
                        elems[off + i] = Value::Int(st.bytes[st.pos + i] as i8 as i32);
                    }
                    st.pos += k;
                    Value::Int(k as i32)
                }
            }
        }
        (BAIS, "readAllBytes") => {
            let rest = st.bytes[st.pos..].to_vec();
            st.pos = n;
            crate::jlstring::byte_array(vm, &rest)?
        }
        (BAIS, "available") => Value::Int((n - st.pos) as i32),
        (BAIS, "skip") => {
            let want = match args.first() {
                Some(Value::Long(l)) => (*l).max(0) as usize,
                _ => 0,
            };
            let k = want.min(n - st.pos);
            st.pos += k;
            Value::Long(k as i64)
        }
        (BAIS, "markSupported") => Value::Int(1),
        (BAIS, "mark") => {
            st.mark = st.pos;
            Value::Null
        }
        (BAIS, "reset") => {
            st.pos = st.mark;
            Value::Null
        }
        _ => return Ok(None),
    };
    vm.fw.io_chars.bytes.insert(recv, st);
    Ok(Some(out))
}

// ── abstract bases for DEX subclasses ───────────────────────────────────

fn dex_base(
    vm: &mut Engine,
    mref_class: &str,
    name: &str,
    sig: &str,
    recv: ObjRef,
    args: &[Value],
) -> Result<Option<Value>, VmExit> {
    match (mref_class, name, sig) {
        (WRITER | READER | OUTPUT_STREAM | INPUT_STREAM, "<init>", _) => Ok(Some(Value::Null)),
        // `close()` base de Reader/Writer/InputStream/OutputStream é no-op no JDK;
        // alcança subclasses DEX sem override via o fallback de herança.
        (WRITER | READER | OUTPUT_STREAM | INPUT_STREAM, "close", "()V") => Ok(Some(Value::Null)),
        // Defaults de InputStream.read(byte[]) / read(byte[],int,int): lê byte a
        // byte via read() do receptor (subclasses DEX que só sobrescrevem read()).
        (INPUT_STREAM, "read", "([B)I") => {
            let Some(Value::Obj(arr)) = args.first().cloned() else {
                return Err(exc("Ljava/lang/NullPointerException;", ""));
            };
            let len = vm.heap.as_array_elems(arr)?.0.len() as i32;
            Ok(Some(vm.invoke_instance(
                recv,
                "read",
                "([BII)I",
                &[Value::Obj(arr), Value::Int(0), Value::Int(len)],
            )?))
        }
        (INPUT_STREAM, "read", "([BII)I") => {
            let Some(Value::Obj(arr)) = args.first().cloned() else {
                return Err(exc("Ljava/lang/NullPointerException;", ""));
            };
            let off = match args.get(1) {
                Some(Value::Int(v)) => *v,
                _ => 0,
            };
            let len = match args.get(2) {
                Some(Value::Int(v)) => *v,
                _ => 0,
            };
            if len == 0 {
                return Ok(Some(Value::Int(0)));
            }
            let mut n = 0i32;
            while n < len {
                match vm.invoke_instance(recv, "read", "()I", &[])? {
                    Value::Int(b) if b >= 0 => {
                        let elems = vm.heap.array_elems_mut(arr)?;
                        if let Some(slot) = elems.get_mut((off + n) as usize) {
                            *slot = Value::Int(i32::from(b as u8 as i8));
                        }
                        n += 1;
                    }
                    _ => break,
                }
            }
            Ok(Some(Value::Int(if n == 0 { -1 } else { n })))
        }
        (FILTER_OS, "<init>", "(Ljava/io/OutputStream;)V") => {
            if let Some(out) = args.first() {
                let _ = vm.heap.put_field(recv, "out", out.clone());
            }
            Ok(Some(Value::Null))
        }
        (WRITER, "write", "(Ljava/lang/String;)V")
        | (WRITER, "write", "(Ljava/lang/String;II)V")
        | (WRITER, "write", "(I)V")
        | (WRITER, "append", _) => {
            let u: Vec<u16> = if sig == "(I)V" || sig.starts_with("(C)") {
                vec![(int(args, 0) as u32 & 0xffff) as u16]
            } else if name == "write" && sig == "(Ljava/lang/String;II)V" {
                let all: Vec<u16> = require_non_null_string(vm, args.first())?
                    .encode_utf16()
                    .collect();
                slice(&all, int(args, 1), int(args, 2))?
            } else if name == "write" {
                require_non_null_string(vm, args.first())?
                    .encode_utf16()
                    .collect()
            } else if args.len() == 3 {
                let all: Vec<u16> = text_of(vm, args.first())?.encode_utf16().collect();
                let (a, b) = check_start_end(all.len(), int(args, 1), int(args, 2))?;
                all[a..b].to_vec()
            } else {
                text_of(vm, args.first())?.encode_utf16().collect()
            };
            let arr = vm
                .heap
                .alloc_array(ElemKind::Int, u.len(), "[C")
                .map_err(crate::err::oom_throwable)?;
            *vm.heap
                .array_elems_mut(arr)
                .map_err(|e| crate::err::vm_error("VM_TYPE_ERROR", e))? =
                u.iter().map(|c| Value::Int(*c as i32)).collect();
            vm.invoke_instance(
                recv,
                "write",
                "([CII)V",
                &[Value::Obj(arr), Value::Int(0), Value::Int(u.len() as i32)],
            )?;
            Ok(Some(if name == "append" {
                Value::Obj(recv)
            } else {
                Value::Null
            }))
        }
        (WRITER, "write", "([C)V") => {
            let len = require_char_array(vm, args.first())?.len() as i32;
            vm.invoke_instance(
                recv,
                "write",
                "([CII)V",
                &[args[0].clone(), Value::Int(0), Value::Int(len)],
            )?;
            Ok(Some(Value::Null))
        }
        (READER, "read", "()I") => {
            let arr = vm
                .heap
                .alloc_array_zeroed(ElemKind::Int, 1, "[C")
                .map_err(crate::err::oom_throwable)?;
            let n = vm
                .invoke_instance(
                    recv,
                    "read",
                    "([CII)I",
                    &[Value::Obj(arr), Value::Int(0), Value::Int(1)],
                )?
                .as_int()
                .unwrap_or(-1);
            Ok(Some(Value::Int(if n <= 0 {
                -1
            } else {
                chars_of(vm, Some(&Value::Obj(arr)))
                    .first()
                    .copied()
                    .unwrap_or(0) as i32
            })))
        }
        (READER, "read", "([C)I") => {
            let len = require_char_array(vm, args.first())?.len() as i32;
            Ok(Some(vm.invoke_instance(
                recv,
                "read",
                "([CII)I",
                &[args[0].clone(), Value::Int(0), Value::Int(len)],
            )?))
        }
        _ => Ok(None),
    }
}

fn buffered_output_stream(
    vm: &mut Engine,
    name: &str,
    sig: &str,
    recv: ObjRef,
    args: &[Value],
) -> Result<Option<Value>, VmExit> {
    if name == "<init>" {
        let Some(out) = obj(args, 0) else {
            return Err(exc("Ljava/lang/NullPointerException;", "out"));
        };
        let _ = vm.heap.put_field(recv, "out", Value::Obj(out));
        let size = if args.len() > 1 { int(args, 1) } else { 8192 };
        if size <= 0 {
            return Err(exc(
                "Ljava/lang/IllegalArgumentException;",
                "Buffer size <= 0",
            ));
        }
        let _ = vm.heap.put_field(recv, "rd_buf_size", Value::Int(size));
        vm.fw.io_chars.bytes.insert(recv, BState::default());
        return Ok(Some(Value::Null));
    }
    let wrapped = match vm.heap.get_field(recv, "out") {
        Ok(Value::Obj(o)) => Some(o),
        _ => None,
    };
    let flush_buffer = |vm: &mut Engine| -> Result<(), VmExit> {
        let pending = {
            let map = &mut vm.fw.io_chars.bytes;
            let st = map.entry(recv).or_default();
            std::mem::take(&mut st.bytes)
        };
        if !pending.is_empty() {
            if let Some(out) = wrapped {
                let b = crate::jlstring::byte_array(vm, &pending)?;
                vm.invoke_instance(out, "write", "([B)V", &[b])?;
            }
        }
        Ok(())
    };
    match name {
        "write" => {
            let data = match sig {
                "(I)V" => vec![int(args, 0) as u8],
                "([B)V" => require_byte_array(vm, args.first())?,
                _ => {
                    let all = require_byte_array(vm, args.first())?;
                    slice(&all, int(args, 1), int(args, 2))?
                }
            };
            (vm.fw
                .io_chars
                .bytes
                .entry(recv)
                .or_default()
                .bytes
                .extend(data));
            let cap = match vm.heap.get_field(recv, "rd_buf_size") {
                Ok(Value::Int(v)) => v.max(1) as usize,
                _ => 8192,
            };
            let over = vm
                .fw
                .io_chars
                .bytes
                .get(&recv)
                .map(|st| st.bytes.len() >= cap)
                .unwrap_or(false);
            if over {
                flush_buffer(vm)?;
            }
            Ok(Some(Value::Null))
        }
        "flush" => {
            flush_buffer(vm)?;
            if let Some(out) = wrapped {
                vm.invoke_instance(out, "flush", "()V", &[])?;
            }
            Ok(Some(Value::Null))
        }
        "close" => {
            let r = flush_buffer(vm);
            if let Some(out) = wrapped {
                let _ = vm.invoke_instance(out, "close", "()V", &[]);
            }
            r?;
            Ok(Some(Value::Null))
        }
        _ => Ok(None),
    }
}

/// `java.io.DataInputStream` (big-endian) sobre qualquer `InputStream`. O
/// stream interno é consultado byte a byte por `read()` com dispatch virtual,
/// então vale para BAIS, BufferedInputStream e subclasses DEX. É o caminho
/// do Kotlin reflect (`BuiltInsBinaryVersion.readFrom`) no launch do F-Droid.
const DATA_IN: &str = "Ljava/io/DataInputStream;";
const DATA_IN_FIELD: &str = "rd$data_in_stream";

/// Lê `n` bytes big-endian do stream interno; EOF antes do fim materializa
/// `EOFException`, como `DataInputStream.readFully` na JDK.
fn data_in_bytes(vm: &mut Engine, recv: ObjRef, n: u32) -> Result<u64, VmExit> {
    let inner = match vm
        .heap
        .get_field(recv, DATA_IN_FIELD)
        .map_err(|e| crate::err::vm_error("INVALID_ARG", e))?
    {
        Value::Obj(r) => r,
        _ => return Err(exc("Ljava/lang/NullPointerException;", "")),
    };
    let mut acc: u64 = 0;
    for _ in 0..n {
        match vm.invoke_instance(inner, "read", "()I", &[])? {
            Value::Int(b) if b >= 0 => acc = (acc << 8) | (b as u64 & 0xff),
            _ => return Err(exc("Ljava/io/EOFException;", "")),
        }
    }
    Ok(acc)
}

fn data_input(
    vm: &mut Engine,
    name: &str,
    sig: &str,
    recv: ObjRef,
    args: &[Value],
) -> Result<Option<Value>, VmExit> {
    if name == "<init>" {
        if sig != "(Ljava/io/InputStream;)V" {
            return Ok(None);
        }
        let inner = args.first().cloned().unwrap_or(Value::Null);
        crate::err::put_field_result(vm.heap.put_field(recv, DATA_IN_FIELD, inner))?;
        return Ok(Some(Value::Null));
    }
    let out = match (name, sig) {
        ("read", "()I") => {
            let inner = match vm.heap.get_field(recv, DATA_IN_FIELD) {
                Ok(Value::Obj(r)) => r,
                _ => return Err(exc("Ljava/lang/NullPointerException;", "")),
            };
            vm.invoke_instance(inner, "read", "()I", &[])?
        }
        ("readByte", "()B") => Value::Int(data_in_bytes(vm, recv, 1)? as u8 as i8 as i32),
        ("readUnsignedByte", "()I") => Value::Int(data_in_bytes(vm, recv, 1)? as i32),
        ("readBoolean", "()Z") => Value::Int((data_in_bytes(vm, recv, 1)? != 0) as i32),
        ("readShort", "()S") => Value::Int(data_in_bytes(vm, recv, 2)? as u16 as i16 as i32),
        ("readUnsignedShort", "()I") => Value::Int(data_in_bytes(vm, recv, 2)? as i32),
        ("readChar", "()C") => Value::Int(data_in_bytes(vm, recv, 2)? as u16 as i32),
        ("readInt", "()I") => Value::Int(data_in_bytes(vm, recv, 4)? as u32 as i32),
        ("readLong", "()J") => Value::Long(data_in_bytes(vm, recv, 8)? as i64),
        ("readFloat", "()F") => Value::Float(f32::from_bits(data_in_bytes(vm, recv, 4)? as u32)),
        ("readDouble", "()D") => Value::Double(f64::from_bits(data_in_bytes(vm, recv, 8)?)),
        ("available", "()I")
        | ("read", "([B)I")
        | ("read", "([BII)I")
        | ("mark", "(I)V")
        | ("reset", "()V")
        | ("markSupported", "()Z")
        | ("skip", "(J)J") => {
            let inner = match vm.heap.get_field(recv, DATA_IN_FIELD) {
                Ok(Value::Obj(r)) => r,
                _ => return Err(exc("Ljava/lang/NullPointerException;", "")),
            };
            vm.invoke_instance(inner, name, sig, args)?
        }
        ("skipBytes", "(I)I") => {
            // Como DataInputStream.skipBytes: pula até n bytes, parando no EOF.
            let n = match args.first() {
                Some(Value::Int(n)) => (*n).max(0) as usize,
                _ => 0,
            };
            let inner = match vm.heap.get_field(recv, DATA_IN_FIELD) {
                Ok(Value::Obj(r)) => r,
                _ => return Err(exc("Ljava/lang/NullPointerException;", "")),
            };
            let mut skipped = 0i32;
            while (skipped as usize) < n {
                match vm.invoke_instance(inner, "read", "()I", &[])? {
                    Value::Int(b) if b >= 0 => skipped += 1,
                    _ => break,
                }
            }
            Value::Int(skipped)
        }
        ("readUTF", "()Ljava/lang/String;") => {
            // Formato UTF do DataInput: u2 de comprimento + bytes (modified UTF-8).
            let len = data_in_bytes(vm, recv, 2)? as usize;
            let inner = match vm.heap.get_field(recv, DATA_IN_FIELD) {
                Ok(Value::Obj(r)) => r,
                _ => return Err(exc("Ljava/lang/NullPointerException;", "")),
            };
            let mut buf = Vec::with_capacity(len);
            for _ in 0..len {
                match vm.invoke_instance(inner, "read", "()I", &[])? {
                    Value::Int(b) if b >= 0 => buf.push(b as u8),
                    _ => return Err(exc("Ljava/io/EOFException;", "")),
                }
            }
            let text = String::from_utf8_lossy(&buf).into_owned();
            Value::Obj(crate::intrinsics::alloc_string(vm, text)?)
        }
        ("close", "()V") => {
            if let Ok(Value::Obj(inner)) = vm.heap.get_field(recv, DATA_IN_FIELD) {
                vm.invoke_instance(inner, "close", "()V", &[])?;
            }
            Value::Null
        }
        _ => return Ok(None),
    };
    Ok(Some(out))
}

/// `java.io.BufferedInputStream` sobre um `InputStream` qualquer. O stream de
/// origem é drenado uma vez no construtor (limitado por `MAX_STREAM_UNITS`) e
/// guardado como `ByteArrayInputStream` interno; `mark`/`reset`/`skip`/`read`
/// delegam a ele, o que dá o mesmo comportamento de posicionamento do JDK para
/// os streams finitos usados pelo app (ex.: `ExifInterface` lendo JPEG).
fn buffered_input(
    vm: &mut Engine,
    name: &str,
    sig: &str,
    recv: ObjRef,
    args: &[Value],
) -> Result<Option<Value>, VmExit> {
    if name == "<init>" {
        if sig != "(Ljava/io/InputStream;I)V" && sig != "(Ljava/io/InputStream;)V" {
            return Ok(None);
        }
        let Some(Value::Obj(inner)) = args.first().cloned() else {
            return Err(exc("Ljava/lang/NullPointerException;", ""));
        };
        let mut bytes: Vec<u8> = Vec::new();
        while bytes.len() < MAX_STREAM_UNITS {
            match vm.invoke_instance(inner, "read", "()I", &[])? {
                Value::Int(b) if b >= 0 => bytes.push(b as u8),
                _ => break,
            }
        }
        let bais = new_byte_input_stream(vm, bytes)?;
        crate::err::put_field_result(vm.heap.put_field(recv, BIS_FIELD, bais))?;
        return Ok(Some(Value::Null));
    }
    let bais = match vm.heap.get_field(recv, BIS_FIELD) {
        Ok(Value::Obj(r)) => r,
        _ => return Err(exc("Ljava/lang/NullPointerException;", "")),
    };
    match name {
        "close" => Ok(Some(Value::Null)),
        "markSupported" | "mark" | "reset" | "skip" | "read" | "available" => {
            Ok(Some(vm.invoke_instance(bais, name, sig, args)?))
        }
        _ => Ok(None),
    }
}

pub fn instance_intrinsic(
    vm: &mut Engine,
    recv_class: &str,
    mref_class: &str,
    name: &str,
    sig: &str,
    recv: ObjRef,
    args: &[Value],
) -> Result<Option<Value>, VmExit> {
    if WRITERS.contains(&recv_class) {
        return writer(vm, recv_class, name, sig, recv, args);
    }
    if READERS.contains(&recv_class) {
        return reader(vm, recv_class, name, sig, recv, args);
    }
    if recv_class == BAOS || recv_class == BAIS {
        return bytes_stream(vm, recv_class, name, sig, recv, args);
    }
    if recv_class == BOS {
        return buffered_output_stream(vm, name, sig, recv, args);
    }
    if recv_class == DATA_IN {
        return data_input(vm, name, sig, recv, args);
    }
    if recv_class == BIS {
        return buffered_input(vm, name, sig, recv, args);
    }
    // Base-class templates apply when the DEX receiver does not override.
    if matches!(
        mref_class,
        WRITER | READER | OUTPUT_STREAM | INPUT_STREAM | FILTER_OS
    ) && (name == "<init>" || vm.cp.resolve_method(recv_class, name, sig).is_none())
    {
        return dex_base(vm, mref_class, name, sig, recv, args);
    }
    Ok(None)
}

#[cfg(test)]
mod data_input_stream_tests {
    use super::*;
    use crate::intrinsics::call_instance_intrinsic;

    /// `DataInputStream` sobre um BAIS host com `bytes`.
    fn data_in(vm: &mut Engine, bytes: Vec<u8>) -> ObjRef {
        let inner = new_byte_input_stream(vm, bytes).unwrap();
        let d = vm
            .heap
            .alloc_instance(DATA_IN.to_string(), Vec::new())
            .unwrap();
        let sig = "(Ljava/io/InputStream;)V";
        call_instance_intrinsic(vm, DATA_IN, "<init>", sig, d, &[inner])
            .unwrap()
            .expect("DataInputStream.<init> tratado");
        d
    }

    fn call(vm: &mut Engine, d: ObjRef, name: &str, sig: &str) -> Result<Value, VmExit> {
        call_instance_intrinsic(vm, DATA_IN, name, sig, d, &[])
            .map(|v| v.expect("DataInputStream tratado"))
    }

    #[test]
    fn reads_big_endian_primitives_like_the_jdk() {
        let mut vm = Engine::new(vec![], Default::default());
        let mut bytes = vec![0, 0, 1, 2]; // int 258
        bytes.extend_from_slice(&[0xFF, 0xFE]); // short -2
        bytes.extend_from_slice(&[0xFF, 0xFE]); // unsigned short 65534
        bytes.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 7]); // long 7
        bytes.push(0x80); // byte -128
        bytes.push(0x01); // boolean true
        let d = data_in(&mut vm, bytes);
        assert_eq!(call(&mut vm, d, "readInt", "()I").unwrap(), Value::Int(258));
        assert_eq!(
            call(&mut vm, d, "readShort", "()S").unwrap(),
            Value::Int(-2)
        );
        assert_eq!(
            call(&mut vm, d, "readUnsignedShort", "()I").unwrap(),
            Value::Int(65534)
        );
        assert_eq!(call(&mut vm, d, "readLong", "()J").unwrap(), Value::Long(7));
        assert_eq!(
            call(&mut vm, d, "readByte", "()B").unwrap(),
            Value::Int(-128)
        );
        assert_eq!(
            call(&mut vm, d, "readBoolean", "()Z").unwrap(),
            Value::Int(1)
        );
    }

    #[test]
    fn eof_inside_a_multibyte_read_throws_eof_exception() {
        let mut vm = Engine::new(vec![], Default::default());
        let d = data_in(&mut vm, vec![0, 1]);
        match call(&mut vm, d, "readInt", "()I") {
            Err(VmExit::Exception(_)) => {}
            other => panic!("esperava EOFException, veio {other:?}"),
        }
    }

    #[test]
    fn read_delegates_to_the_inner_stream_and_returns_eof_as_minus_one() {
        let mut vm = Engine::new(vec![], Default::default());
        let d = data_in(&mut vm, vec![9]);
        assert_eq!(call(&mut vm, d, "read", "()I").unwrap(), Value::Int(9));
        assert_eq!(call(&mut vm, d, "read", "()I").unwrap(), Value::Int(-1));
    }

    fn alloc_reader(vm: &mut Engine, cls: &str) -> ObjRef {
        let r = vm.heap.alloc_instance(cls.to_string(), vec![]);
        r.unwrap()
    }

    #[test]
    fn cyclic_and_overly_deep_reader_chains_throw_io_exception() {
        let mut vm = Engine::new(vec![], Default::default());
        let a = alloc_reader(&mut vm, BR);
        let b = alloc_reader(&mut vm, BR);
        rput(
            &mut vm,
            a,
            RState {
                source: Source::Reader(b),
                chars: Vec::new(),
                pos: 0,
                mark: 0,
                loaded: false,
                closed: false,
            },
        );
        rput(
            &mut vm,
            b,
            RState {
                source: Source::Reader(a),
                chars: Vec::new(),
                pos: 0,
                mark: 0,
                loaded: false,
                closed: false,
            },
        );
        assert!(matches!(
            load(&mut vm, a),
            Err(VmExit::Exception(t)) if t.class == "Ljava/io/IOException;"
        ));

        let mut cur = alloc_reader(&mut vm, SR);
        rput(
            &mut vm,
            cur,
            RState {
                source: Source::Text,
                chars: vec![u16::from(b'x')],
                pos: 0,
                mark: 0,
                loaded: true,
                closed: false,
            },
        );
        for _ in 0..=MAX_READER_CHAIN_DEPTH {
            let wrap = alloc_reader(&mut vm, BR);
            rput(
                &mut vm,
                wrap,
                RState {
                    source: Source::Reader(cur),
                    chars: Vec::new(),
                    pos: 0,
                    mark: 0,
                    loaded: false,
                    closed: false,
                },
            );
            cur = wrap;
        }
        assert!(matches!(
            load(&mut vm, cur),
            Err(VmExit::Exception(t)) if t.class == "Ljava/io/IOException;"
        ));
    }
}
