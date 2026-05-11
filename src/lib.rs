mod mappings;

use jni::objects::{JObject, JObjectArray, JValue};
use jni::sys::{jint, jsize};
use jni::{JNIEnv, JavaVM};
use std::sync::atomic::{AtomicUsize, Ordering};
use windows::core::s;
use windows::Win32::System::Console::{AllocConsole, FreeConsole, GetConsoleWindow};
use windows::Win32::System::LibraryLoader::FreeLibraryAndExitThread;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_DELETE};
use windows::Win32::UI::WindowsAndMessaging::{MessageBoxA, PostMessageA, WM_CLOSE};
use windows::{
    core::*, Win32::Foundation::*, Win32::System::LibraryLoader::*,
    Win32::System::SystemServices::*,
};

static DLL_MODULE: AtomicUsize = AtomicUsize::new(0);

enum JVMError {
    DllNotFound,
    JvmNotFound,
}

impl ToString for JVMError {
    fn to_string(&self) -> String {
        match self {
            JVMError::DllNotFound => "DllNotFound".to_owned(),
            JVMError::JvmNotFound => "JvmNotFound".to_owned(),
        }
    }
}

trait UnwrapOrMsgBoxAndExit<T, E: std::fmt::Display> {
    fn unwrap_or_msgbox_and_exit(self, text: Option<&str>) -> T;
}

impl<T, E: std::fmt::Display> UnwrapOrMsgBoxAndExit<T, E> for std::result::Result<T, E> {
    fn unwrap_or_msgbox_and_exit(self, text: Option<&str>) -> T {
        self.unwrap_or_else(|err| {
            if let Some(t) = text {
                message_box(t);
            } else {
                message_box(err.to_string().as_str());
            }
            std::process::exit(1);
        })
    }
}

type JNIGetCreatedJavaVMs = fn(vmBuf: *mut *mut JavaVM, bufLen: jsize, nVMs: *mut jsize) -> jint;

fn message_box(text: &str) {
    unsafe {
        let null_terminated_text = text.to_owned() + "\0";
        MessageBoxA(
            HWND(std::ptr::null_mut()),
            PCSTR(null_terminated_text.as_ptr()),
            s!("dll"),
            Default::default(),
        );
    }
}

fn create_console() {
    unsafe {
        let _ = AllocConsole();
    }
}

fn log(msg: &str) {
    use std::io::Write;
    let line = format!("[mongoose] {}\n", msg);
    if let Ok(mut f) = std::fs::OpenOptions::new().write(true).open("CONOUT$") {
        let _ = f.write_all(line.as_bytes());
    }
    // Persistent file log as fallback.
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open("mongoose.log")
    {
        let _ = f.write_all(line.as_bytes());
    }
}

fn get_jvm() -> std::result::Result<JavaVM, JVMError> {
    unsafe {
        let jvm_dll = match GetModuleHandleA(s!("jvm.dll")) {
            Ok(h) => h,
            Err(_) => return Err(JVMError::DllNotFound),
        };

        let ptr = GetProcAddress(jvm_dll, s!("JNI_GetCreatedJavaVMs")).unwrap();
        let get_created: JNIGetCreatedJavaVMs = std::mem::transmute(ptr);

        let mut jvm_ptr: *mut JavaVM = std::ptr::null_mut();
        let mut found: jsize = 0;
        get_created(&mut jvm_ptr, 1, &mut found);

        match JavaVM::from_raw(jvm_ptr as _) {
            Ok(jvm) => Ok(jvm),
            Err(_) => Err(JVMError::JvmNotFound),
        }
    }
}

fn reflect_get_obj<'local>(
    env: &mut JNIEnv<'local>,
    obj: &JObject,
    field_name: &str,
) -> Option<JObject<'local>> {
    let cls = env.get_object_class(obj).ok()?;
    let name_jstr = env.new_string(field_name).ok()?;
    let field = env
        .call_method(
            &cls,
            "getDeclaredField",
            "(Ljava/lang/String;)Ljava/lang/reflect/Field;",
            &[JValue::Object(&JObject::from(name_jstr))],
        )
        .ok()?
        .l()
        .ok()?;
    let _ = env.call_method(&field, "setAccessible", "(Z)V", &[JValue::Bool(1)]);
    let val = env
        .call_method(
            &field,
            "get",
            "(Ljava/lang/Object;)Ljava/lang/Object;",
            &[JValue::Object(obj)],
        )
        .ok()?
        .l()
        .ok()?;
    if val.is_null() {
        None
    } else {
        Some(val)
    }
}

/// Waits until Minecraft's thePlayer field is non-null (world loaded).
fn wait_for_player<'local>(
    env: &mut JNIEnv<'local>,
    minecraft: &JObject,
    field_name: &str,
) -> JObject<'local> {
    let mut waiting = false;
    loop {
        let result = reflect_get_obj(env, minecraft, field_name);
        let _ = env.exception_clear();

        match result {
            Some(player) => return player,
            None => {
                if !waiting {
                    log("waiting for player to spawn...");
                    waiting = true;
                }
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
        }
    }
}

/// Collects java.lang.reflect.Field GlobalRefs for all float fields
/// declared in the player's superclass hierarchy (depth 1-5).
/// This discovers moveForward/moveStrafing without knowing obfuscated names.
fn collect_float_fields_from_superclasses(
    env: &mut JNIEnv,
    player: &JObject,
) -> Vec<jni::objects::GlobalRef> {
    let mut result = Vec::new();

    let mut cls: JObject = match env.get_object_class(player) {
        Ok(c) => c.into(),
        Err(_) => return result,
    };

    for depth in 0..8usize {
        let super_cls = env
            .call_method(&cls, "getSuperclass", "()Ljava/lang/Class;", &[])
            .ok()
            .and_then(|v| v.l().ok());

        let super_cls = match super_cls {
            Some(c) if !c.is_null() => c,
            _ => break,
        };

        // moveForward lives in superclasses, not EntityPlayerSP itself (depth 0)
        if depth >= 1 && depth <= 5 {
            let fields_obj = env
                .call_method(
                    &super_cls,
                    "getDeclaredFields",
                    "()[Ljava/lang/reflect/Field;",
                    &[],
                )
                .ok()
                .and_then(|v| v.l().ok());

            if let Some(fo) = fields_obj {
                let arr: JObjectArray = unsafe { JObjectArray::from_raw(fo.into_raw()) };
                let len = env.get_array_length(&arr).unwrap_or(0);

                for i in 0..len {
                    let field_obj = match env.get_object_array_element(&arr, i) {
                        Ok(o) => o,
                        Err(_) => continue,
                    };

                    let type_name = env
                        .call_method(&field_obj, "getType", "()Ljava/lang/Class;", &[])
                        .and_then(|v| v.l())
                        .and_then(|c| env.call_method(&c, "getName", "()Ljava/lang/String;", &[]))
                        .and_then(|v| v.l())
                        .and_then(|s| env.get_string((&s).into()).map(|j| String::from(j)))
                        .unwrap_or_default();

                    if type_name != "float" {
                        continue;
                    }

                    let field_name = env
                        .call_method(&field_obj, "getName", "()Ljava/lang/String;", &[])
                        .and_then(|v| v.l())
                        .and_then(|s| env.get_string((&s).into()).map(|j| String::from(j)))
                        .unwrap_or_default();

                    // Make the field accessible (required for private fields)
                    let _ =
                        env.call_method(&field_obj, "setAccessible", "(Z)V", &[JValue::Bool(1)]);

                    log(&format!("  [depth={}] float field: {}", depth, field_name));

                    if let Ok(gref) = env.new_global_ref(&field_obj) {
                        result.push(gref);
                    }
                }
            }
        }

        let _ = env.exception_clear();
        cls = super_cls;
    }

    result
}

/// Returns true if the player is moving forward.
/// Reads each discovered float field via reflection and checks if any
/// is in the "movement" range (0.05, 1.1] — moveForward is 0.8 when walking.
fn is_moving_forward(
    env: &mut JNIEnv,
    player: &JObject,
    fields: &[jni::objects::GlobalRef],
) -> bool {
    for field_ref in fields {
        let val = env
            .call_method(
                field_ref.as_obj(),
                "getFloat",
                "(Ljava/lang/Object;)F",
                &[JValue::Object(player)],
            )
            .ok()
            .and_then(|v| v.f().ok())
            .unwrap_or(0.0);

        let _ = env.exception_clear();

        // moveForward = ~0.8 when walking forward, 0.0 when stationary
        // Filter: exclude near-zero noise and values > 1.1 (health, etc.)
        if val > 0.05 && val <= 1.1 {
            return true;
        }
    }
    false
}

fn attach() {
    unsafe {
        create_console();
        log("console created");

        let jvm = get_jvm().unwrap_or_else(|err| {
            message_box(err.to_string().as_str());
            std::process::exit(1);
        });
        log("JVM found");

        let mut env = jvm
            .attach_current_thread()
            .unwrap_or_msgbox_and_exit(Some("Failed to attach thread."));
        log("thread attached");

        let (version, maps) = mappings::detect_and_load(&mut env).unwrap_or_else(|| {
            message_box("No mappings found for detected MC version.");
            std::process::exit(1);
        });
        log(&format!("mappings loaded: {}", version));

        let mc_class_name = maps.class("Minecraft");
        let minecraft_class = env
            .find_class(mc_class_name)
            .unwrap_or_msgbox_and_exit(Some("Minecraft class not found"));

        let (get_inst_name, get_inst_sig) =
            maps.method("Minecraft", "getInstance").unwrap_or_else(|| {
                message_box("getInstance not in mappings");
                std::process::exit(1);
            });

        let minecraft = env
            .call_static_method(&minecraft_class, get_inst_name, get_inst_sig, &[])
            .unwrap_or_msgbox_and_exit(None)
            .l()
            .unwrap();
        log("Minecraft instance ok");

        let player_field_obf = maps.field("Minecraft", "thePlayer").unwrap_or_else(|| {
            message_box("thePlayer not in mappings");
            std::process::exit(1);
        });

        // Wait for thePlayer to be non-null — world may still be loading
        log("waiting for player...");
        let player = wait_for_player(&mut env, &minecraft, player_field_obf);
        log("player found");

        let (set_sprint_name, set_sprint_sig) = maps
            .method("EntityLivingBase", "setSprinting")
            .unwrap_or_else(|| {
                message_box("setSprinting not in mappings");
                std::process::exit(1);
            });

        let move_forward_obf = maps.field("EntityLivingBase", "moveForward");
        log(&format!("moveForward field: {:?}", move_forward_obf));

        log("starting sprint loop");
        log("press DELETE to detach");
        let mut tick: u64 = 0;
        loop {
            if unsafe { GetAsyncKeyState(VK_DELETE.0 as i32) } as u16 & 0x8000 != 0 {
                let _ = env.call_method(
                    &player,
                    set_sprint_name,
                    set_sprint_sig,
                    &[JValue::from(false)],
                );
                log("detaching...");
                std::thread::sleep(std::time::Duration::from_millis(100));
                unsafe {
                    let console_wnd = GetConsoleWindow();
                    FreeConsole();
                    let _ = PostMessageA(console_wnd, WM_CLOSE, None, None);
                    let handle = HMODULE(DLL_MODULE.load(Ordering::SeqCst) as *mut _);
                    FreeLibraryAndExitThread(handle, 0);
                }
            }

            let is_moving = move_forward_obf
                .and_then(|f| env.get_field(&player, f, "F").ok())
                .and_then(|v| v.f().ok())
                .map(|f| f > 0.0)
                .unwrap_or(false);

            let _ = env.call_method(
                &player,
                set_sprint_name,
                set_sprint_sig,
                &[JValue::from(is_moving)],
            );

            tick += 1;
            if tick % 100 == 0 {
                log(&format!("tick {} | moving={}", tick, is_moving));
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
}

#[no_mangle]
extern "system" fn DllMain(dll_module: HMODULE, call_reason: u32, _: *mut ()) -> bool {
    match call_reason {
        DLL_PROCESS_ATTACH => {
            DLL_MODULE.store(dll_module.0 as usize, Ordering::SeqCst);
            std::thread::spawn(attach);
        }
        _ => (),
    }
    true
}
