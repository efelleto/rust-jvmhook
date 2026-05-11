# mongoose-client

A Minecraft DLL hook written in Rust. Injects into a running Minecraft process, attaches to the JVM via JNI, resolves obfuscated class/field/method names using embedded MCP mappings, and executes game-level logic, all without modding APIs or game restarts.

Supports **1.7.10** and **1.8.9** vanilla with automatic version detection.

---

## How it works

### 1. DLL Injection & JVM Discovery

When injected, `DllMain` spawns a thread that locates the JVM inside the target process by calling `JNI_GetCreatedJavaVMs`, obtained at runtime via `GetProcAddress` on `jvm.dll`.

```rust
// src/lib.rs
let jvm_dll = GetModuleHandleA(s!("jvm.dll"))?;
let get_created: JNIGetCreatedJavaVMs =
    std::mem::transmute(GetProcAddress(jvm_dll, s!("JNI_GetCreatedJavaVMs")));

get_created(&mut jvm_ptr, 1, &mut found);
let jvm = JavaVM::from_raw(jvm_ptr)?;
let mut env = jvm.attach_current_thread()?;
```

No JVM is spawned, we attach to the one already running inside Minecraft.

---

### 2. Automatic Version Detection

Instead of probing class names (which collide across versions), we verify the version by actually calling each version's Minecraft singleton getter and checking the return value is non-null.

```rust
// src/mappings.rs
fn probe_minecraft_singleton(env, class, method, sig) -> bool {
    let cls = env.find_class(class)?;
    let obj = env.call_static_method(&cls, method, sig, &[])?;
    !obj.is_null()
}

fn detect_version(env) -> &'static str {
    if probe_minecraft_singleton(env, "ave", "A", "()Lave;") { return "1.8.9"; }
    if probe_minecraft_singleton(env, "bao", "B", "()Lbao;") { return "1.7.10"; }
    "unknown"
}
```

| Version | Minecraft class | Singleton method |
|---------|----------------|-----------------|
| 1.8.9   | `ave`          | `A()`           |
| 1.7.10  | `bao`          | `B()`           |

---

### 3. MCP Mappings

Obfuscated names are resolved through TOML mapping files embedded at compile time via `include_str!`. Each file maps human-readable MCP names to their obfuscated counterparts.

```toml
# mappings/1.8.9.toml
[classes]
Minecraft      = "ave"
EntityPlayerSP = "bew"

[fields.Minecraft]
thePlayer = "h"

[fields.EntityLivingBase]
moveForward = "ba"

[methods.Minecraft]
getInstance  = { name = "A", sig = "()Lave;" }

[methods.EntityLivingBase]
setSprinting = { name = "d", sig = "(Z)V" }
```

```rust
// src/mappings.rs
pub fn detect_and_load(env: &mut JNIEnv) -> Option<(String, Mappings)> {
    let version = detect_version(env);
    let content = match version {
        "1.8.9"  => include_str!("../mappings/1.8.9.toml"),
        "1.7.10" => include_str!("../mappings/1.7.10.toml"),
        _ => return None,
    };
    let mappings: Mappings = toml::from_str(content).ok()?;
    Some((version.to_owned(), mappings))
}
```

Mappings are embedded into the DLL binary, no external files needed at runtime.

---

### 4. Player Field Access via Reflection

Because the field type descriptor changes between versions, we access `thePlayer` using Java reflection instead of a direct JNI `GetFieldID` call (which requires an exact type signature).

```rust
// src/lib.rs
fn reflect_get_obj(env, obj, field_name) -> Option<JObject> {
    let cls = env.get_object_class(obj)?;
    let field = env.call_method(&cls, "getDeclaredField",
        "(Ljava/lang/String;)Ljava/lang/reflect/Field;",
        &[JValue::Object(&env.new_string(field_name)?)]
    )?.l()?;
    env.call_method(&field, "setAccessible", "(Z)V", &[JValue::Bool(1)]);
    let val = env.call_method(&field, "get",
        "(Ljava/lang/Object;)Ljava/lang/Object;",
        &[JValue::Object(obj)]
    )?.l()?;
    if val.is_null() { None } else { Some(val) }
}
```

This also handles the world-loading delay, the hook waits until `thePlayer` is non-null before continuing.

---

### 5. Sprint Module

Reads the `moveForward` float field directly from the player object each tick. If the player is moving forward, calls `setSprinting(true)`.

```rust
// src/lib.rs — sprint loop (every 50ms)
let is_moving = env.get_field(&player, move_forward_obf, "F")
    .ok().and_then(|v| v.f().ok())
    .map(|f| f > 0.0)
    .unwrap_or(false);

env.call_method(&player, set_sprint_name, set_sprint_sig,
    &[JValue::from(is_moving)]);
```

| Version | `moveForward` field | `setSprinting` method |
|---------|--------------------|-----------------------|
| 1.8.9   | `ba`               | `d(Z)V`               |
| 1.7.10  | `be`               | `c(Z)V`               |

---

### 6. Clean Detach

Press **DELETE** in-game to unload the DLL without crashing Minecraft. The hook disables sprint, detaches the console from the process, and calls `FreeLibraryAndExitThread`.

```rust
if GetAsyncKeyState(VK_DELETE.0 as i32) as u16 & 0x8000 != 0 {
    env.call_method(&player, set_sprint_name, set_sprint_sig,
        &[JValue::from(false)]);
    log("detaching...");
    FreeConsole();
    PostMessageA(console_wnd, WM_CLOSE, None, None);
    FreeLibraryAndExitThread(handle, 0);
}
```

---

## Mapper CLI

Generates TOML mapping files from raw MCP data. Supports both the legacy CSV format (1.7.10 / 1.8.9) and the Mojang format (1.13+).

```
mapper.exe -v <version> -i <mcp_conf_dir> -o <output.toml>
```

**Example — 1.8.9 (MCP-919):**
```
mapper.exe -v 1.8.9 -i C:\mcp\1.8.9\conf -o mappings\1.8.9.toml
```

Input files expected in `<mcp_conf_dir>`:
- `joined.srg` — obfuscated ↔ SRG name table
- `fields.csv` — SRG field name ↔ MCP name
- `methods.csv` — SRG method name ↔ MCP name

MCP data sources:
- **1.8.9**: [modcoderpack.com](http://www.modcoderpack.com/)
- **1.7.10**: [modcoderpack.com](http://www.modcoderpack.com/)

---

## Building

Requires the MSVC toolchain (`x86_64-pc-windows-msvc`).

```
cargo build --release
```

Output: `target\release\mongoose_client.dll`

Inject the DLL into a running Minecraft process using any DLL injector.

---

## Project Structure

```
mongoose-client/
├── src/
│   ├── lib.rs          # DLL entry point, JVM hook, sprint module
│   ├── mappings.rs     # Version detection, TOML loading
│   └── bin/
│       └── mapper.rs   # MCP → TOML converter CLI
├── mappings/
│   ├── 1.8.9.toml      # Embedded at compile time
│   └── 1.7.10.toml     # Embedded at compile time
└── Cargo.toml
```

---

## Acknowledgements

Mapping data and tooling inspired by:
- [hiraeeth/mcp-generator](https://github.com/hiraeeth/mcp-generator)
