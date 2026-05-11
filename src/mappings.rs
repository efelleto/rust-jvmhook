use std::collections::HashMap;
use serde::Deserialize;

#[derive(Deserialize, Clone)]
pub struct MethodEntry {
    pub name: String,
    pub sig: String,
}

#[derive(Deserialize, Clone, Default)]
pub struct Mappings {
    #[serde(default)]
    pub classes: HashMap<String, String>,
    #[serde(default)]
    pub fields: HashMap<String, HashMap<String, String>>,
    #[serde(default)]
    pub methods: HashMap<String, HashMap<String, MethodEntry>>,
}

impl Mappings {
    pub fn class<'a>(&'a self, name: &'a str) -> &'a str {
        self.classes.get(name).map(|s| s.as_str()).unwrap_or(name)
    }

    pub fn field<'a>(&'a self, class: &'a str, field: &'a str) -> Option<&'a str> {
        self.fields.get(class)?.get(field).map(|s| s.as_str())
    }

    pub fn method<'a>(&'a self, class: &'a str, method: &'a str) -> Option<(&'a str, &'a str)> {
        let m = self.methods.get(class)?.get(method)?;
        Some((m.name.as_str(), m.sig.as_str()))
    }
}

fn probe_minecraft_singleton(
    env: &mut jni::JNIEnv,
    class: &str,
    method: &str,
    sig: &str,
) -> bool {
    let result = (|| -> Option<bool> {
        let cls = env.find_class(class).ok()?;
        let obj = env
            .call_static_method(&cls, method, sig, &[])
            .ok()?
            .l()
            .ok()?;
        Some(!obj.is_null())
    })();
    let _ = env.exception_clear();
    result.unwrap_or(false)
}

fn detect_version(env: &mut jni::JNIEnv) -> &'static str {
    // Verify by calling the actual singleton getter — avoids false positives
    // from short obfuscated class names that collide across versions.
    if probe_minecraft_singleton(env, "ave", "A", "()Lave;") {
        return "1.8.9";
    }
    if probe_minecraft_singleton(env, "bao", "B", "()Lbao;") {
        return "1.7.10";
    }
    "unknown"
}

pub fn detect_and_load(env: &mut jni::JNIEnv) -> Option<(String, Mappings)> {
    let version = detect_version(env);
    let content = match version {
        "1.8.9"  => include_str!("../mappings/1.8.9.toml"),
        "1.7.10" => include_str!("../mappings/1.7.10.toml"),
        _ => return None,
    };
    let mappings: Mappings = toml::from_str(content).ok()?;
    Some((version.to_owned(), mappings))
}
