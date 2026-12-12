use jni::{objects::{JByteBuffer, JClass, JString}, sys::{jbyteArray, jint, jlong, jstring}, JNIEnv};
use rd_apk::Apk;
use rd_vm::{Engine, VmConfig};
use std::{cell::RefCell, fs::File, io::Read, os::fd::BorrowedFd, panic::{catch_unwind, AssertUnwindSafe}};

// Each isolated service has one serial worker. The guest and its virtual
// filesystem disappear with the service. No Android context enters the VM.
thread_local! { static GUEST: RefCell<Option<Engine>> = const { RefCell::new(None) }; }
const MAX_APK: u64 = 256 << 20;
const MAX_DEX: u64 = 192 << 20;
type Result<T> = std::result::Result<T, String>;

fn message(e: impl std::fmt::Display) -> String { e.to_string() }

fn checked<T: Default>(env: &mut JNIEnv, work: impl FnOnce(&mut JNIEnv) -> Result<T>) -> T {
    match catch_unwind(AssertUnwindSafe(|| work(env))) {
        Ok(Ok(value)) => value,
        result => {
            let reason = match result {
                Ok(Err(reason)) => reason,
                _ => "The APK runtime stopped.".to_owned(),
            };
            let _ = env.throw_new("java/lang/IllegalStateException", reason);
            T::default()
        }
    }
}

fn class_descriptor(package: &str, name: &str) -> String {
    let full = if name.starts_with('.') { format!("{package}{name}") }
        else if !name.contains('.') { format!("{package}.{name}") } else { name.to_owned() };
    format!("L{};", full.replace('.', "/"))
}

fn start(fd: i32, landscape: bool, locale: &str) -> Result<Engine> {
    // The exporting process hands us a read-only descriptor, not a path.
    let owned = unsafe { BorrowedFd::borrow_raw(fd) }.try_clone_to_owned().map_err(message)?;
    let mut bytes = Vec::new();
    let mut source = File::from(owned);
    // dup shares its offset with the host's retained descriptor. A retry
    // after an isolated process failure must read from the beginning.
    use std::io::Seek;
    source.rewind().map_err(message)?;
    source.take(MAX_APK + 1).read_to_end(&mut bytes).map_err(message)?;
    if bytes.len() as u64 > MAX_APK { return Err("APK exceeds 256 MiB.".into()); }
    let apk = Apk::from_bytes(bytes).map_err(message)?;
    let launcher = apk.launcher_activities().into_iter().next().ok_or("No launcher activity.")?;
    let package = apk.manifest.package.clone();
    let activity = class_descriptor(&package, launcher.target_activity.as_deref().unwrap_or(&launcher.class_name));
    let mut dexes = Vec::new();
    let mut size = 0u64;
    for name in &apk.dex_files {
        let entry = apk.zip.find(name).ok_or("Missing DEX file.")?;
        size = size.saturating_add(entry.uncompressed_size);
        if size > MAX_DEX { return Err("DEX files exceed the runtime limit.".into()); }
        dexes.push(rd_dex::Dex::parse(apk.zip.read_entry(entry).map_err(message)?).map_err(message)?);
    }
    if dexes.is_empty() { return Err("No runnable DEX code.".into()); }
    let mut engine = Engine::new(dexes, VmConfig::app_runtime());
    if let Some(name) = &apk.manifest.application.name {
        engine.set_application_class(class_descriptor(&package, name));
    }
    engine.set_resources(apk);
    if landscape { engine.m10_set_orientation("landscape").map_err(message)?; }
    if !locale.is_empty() { engine.m10_set_locale(locale).map_err(message)?; }
    engine.launch_app(&activity, &package, Vec::new()).map_err(message)?;
    if engine.view_tree().is_none() { return Err("The APK did not open a window.".into()); }
    Ok(engine)
}

#[no_mangle]
pub extern "system" fn Java_com_aefyr_sai_runner_RunnerService_openGuest(mut env: JNIEnv, _: JClass, fd: jint,
        landscape: jint, locale: JString) {
    checked(&mut env, |env| {
        let tag: String = env.get_string(&locale).map_err(message)?.into();
        let engine = start(fd, landscape != 0, &tag)?;
        GUEST.with(|g| g.replace(Some(engine)));
        Ok(())
    })
}

#[no_mangle]
pub extern "system" fn Java_com_aefyr_sai_runner_RunnerService_step(mut env: JNIEnv, _: JClass,
        kind: jint, x: jint, y: jint, end_x: jint, end_y: jint, value: JString) -> jint {
    checked(&mut env, |env| GUEST.with(|g| {
        let mut slot = g.borrow_mut();
        let e = slot.as_mut().ok_or("No running APK.")?;
        e.reset_fuel_window();
        match kind {
            0 => { if e.advance_clock(x.clamp(0, 500) as u64).map_err(message)? == 0 { return Ok(0); } }
            1 => { e.touch_app(x, y).map_err(message)?; }
            2 => {
                let duration: String = env.get_string(&value).map_err(message)?.into();
                e.swipe_app(x, y, end_x, end_y, duration.parse().unwrap_or(220).clamp(1, 2000)).map_err(message)?;
            }
            3 => {
                let text: String = env.get_string(&value).map_err(message)?.into();
                if let Err(failure) = e.type_text(&text, false) {
                    if message(&failure).contains("INVALID_STATE") { return Ok(0); }
                    return Err(message(failure));
                }
            }
            4 => { let key: String = env.get_string(&value).map_err(message)?.into(); e.key_event(&key).map_err(message)?; }
            5 => {
                let landscape = x != 0;
                let (w, h) = e.viewport_px();
                if (w > h) == landscape { return Ok(0); }
                e.m10_set_orientation(if landscape { "landscape" } else { "portrait" }).map_err(message)?;
            }
            6 => {
                let text: String = env.get_string(&value).map_err(message)?.into();
                if y < 0 || end_x < 0 || end_y < 0 || !e.change_input(x as u32, y as usize,
                        end_x as usize, end_y as usize, &text).map_err(message)? { return Ok(2); }
            }
            _ => return Err("Unknown input.".into()),
        }
        let _ = e.maybe_gc();
        Ok(if e.has_app_window() { 1 } else { -1 })
    }))
}

fn decorate_checks(e: &Engine, node: &mut rd_vm::framework::UiNode, marks: &mut Vec<(i32, i32, bool)>) {
    if node.class.ends_with("CheckBox") && node.visibility == rd_vm::framework::Vis::Visible {
        let (x, y, w, h) = node.bounds;
        if w >= 34 && h >= 24 {
            if let Some(checked) = e.checkbox_at(x.saturating_add(12), y.saturating_add(h / 2)) {
                node.text.insert_str(0, "          ");
                marks.push((x.saturating_add(7), y.saturating_add(h / 2).saturating_sub(10), checked));
            }
        }
    }
    for child in &mut node.children { decorate_checks(e, child, marks); }
}

fn raster() -> Result<rd_render::Framebuffer> {
    GUEST.with(|g| {
        let mut slot = g.borrow_mut();
        let e = slot.as_mut().ok_or("No running APK.")?;
        e.reset_fuel_window();
        e.draw_frame().map_err(message)?;
        let mut tree = e.view_tree().ok_or("The app closed its window.")?;
        let mut checks = Vec::new();
        decorate_checks(e, &mut tree, &mut checks);
        let (w,h) = e.viewport_px();
        let mut pixels = rd_render::render_snapshot_sized(&tree, w as usize, h as usize);
        for (x, y, checked) in checks {
            pixels.rect(x, y, 20, 20, (70, 65, 75));
            pixels.rect(x + 2, y + 2, 16, 16, if checked { (99, 71, 127) } else { (247, 247, 247) });
            if checked {
                for i in 0..5 { pixels.rect(x + 3 + i, y + 9 + i, 2, 2, (255, 255, 255)); }
                for i in 0..9 { pixels.rect(x + 7 + i, y + 13 - i, 2, 2, (255, 255, 255)); }
            }
        }
        if e.has_frame() { e.rasterize_frame(&mut pixels.px, pixels.w, pixels.h); }
        Ok(pixels)
    })
}

#[no_mangle]
pub extern "system" fn Java_com_aefyr_sai_runner_RunnerService_frame(mut env: JNIEnv, _: JClass) -> jbyteArray {
    checked(&mut env, |env| Ok(env.byte_array_from_slice(&raster()?.to_png()).map_err(message)?.into_raw()))
}

#[no_mangle]
pub extern "system" fn Java_com_aefyr_sai_runner_RunnerService_viewport(mut env: JNIEnv, _: JClass) -> jlong {
    checked(&mut env, |_| GUEST.with(|g| {
        let slot = g.borrow();
        let (w, h) = slot.as_ref().ok_or("No running APK.")?.viewport_px();
        Ok(i64::from(w) << 32 | i64::from(h))
    }))
}

#[no_mangle]
pub extern "system" fn Java_com_aefyr_sai_runner_RunnerService_pixels(mut env: JNIEnv, _: JClass, buffer: JByteBuffer) {
    checked(&mut env, |env| {
        let frame = raster()?;
        let pixels = frame.w.checked_mul(frame.h).ok_or("Invalid frame size.")?;
        let len = pixels.checked_mul(4).ok_or("Invalid frame size.")?;
        if frame.px.len() / 3 != pixels || env.get_direct_buffer_capacity(&buffer).map_err(message)? < len {
            return Err("Invalid frame buffer.".into());
        }
        let address = env.get_direct_buffer_address(&buffer).map_err(message)?;
        // The isolated worker exclusively owns the writable mapping until
        // the host has copied the frame and acknowledged it.
        let out = unsafe { std::slice::from_raw_parts_mut(address, len) };
        for (src, dst) in frame.px.chunks_exact(3).zip(out.chunks_exact_mut(4)) {
            dst.copy_from_slice(&[src[0], src[1], src[2], 255]);
        }
        Ok(())
    })
}

#[no_mangle]
pub extern "system" fn Java_com_aefyr_sai_runner_RunnerService_targetAt(mut env: JNIEnv, _: JClass, x: jint, y: jint) -> jint {
    checked(&mut env, |_| GUEST.with(|g| Ok(g.borrow().as_ref().ok_or("No running APK.")?
        .input_target(x, y).unwrap_or(0) as i32)))
}

#[no_mangle]
pub extern "system" fn Java_com_aefyr_sai_runner_RunnerService_hasCustomEditor(mut env: JNIEnv, _: JClass) -> jint {
    checked(&mut env, |_| GUEST.with(|g| Ok(i32::from(g.borrow_mut().as_mut()
        .ok_or("No running APK.")?.has_custom_input()))))
}

#[no_mangle]
pub extern "system" fn Java_com_aefyr_sai_runner_RunnerService_editor(mut env: JNIEnv, _: JClass, target: jint) -> jstring {
    checked(&mut env, |env| GUEST.with(|g| {
        let mut slot = g.borrow_mut();
        let engine = slot.as_mut().ok_or("No running APK.")?;
        let Some((info, text)) = engine.focus_input(target as u32).map_err(message)? else {
            return Ok(std::ptr::null_mut());
        };
        if text.encode_utf16().count() > 32768 { return Ok(std::ptr::null_mut()); }
        let header = info.map(|i| i.to_string()).join(",");
        Ok(env.new_string(format!("{header}\n{text}")).map_err(message)?.into_raw())
    }))
}
