/// Minecraft MCP → TOML mapper
/// Reads MCP mapping files and generates mappings/VERSION.toml.
///
/// Usage:
/// mapper.exe -v <version> -i <path> -o <output>
///
/// MCP files download: http://www.modcoderpack.com/
///   CSV format (Legacy):  mcp.zip → fields.csv, methods.csv, joined.srg
///   Mojang format (1.13+): client_mappings.txt + joined.tsrg
use std::collections::HashMap;
use std::fs;

// SRG parsing

struct SrgMaps {
    obf_to_srg_class: HashMap<String, String>,
    field_obf: HashMap<String, (String, String)>, // srg_id → (obf_class, obf_field)
    method_obf: HashMap<String, (String, String, String)>, // srg_id → (obf_class, obf_name, obf_desc)
}

fn parse_joined_srg(content: &str) -> SrgMaps {
    let mut obf_to_srg_class = HashMap::new();
    let mut field_obf = HashMap::new();
    let mut method_obf = HashMap::new();

    for line in content.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        match parts.as_slice() {
            ["CL:", obf, srg] => {
                obf_to_srg_class.insert(obf.to_string(), srg.to_string());
            }
            ["FD:", obf_path, srg_path] => {
                if let (Some(a), Some(b)) = (obf_path.rfind('/'), srg_path.rfind('/')) {
                    let obf_class = obf_path[..a].to_owned();
                    let obf_field = obf_path[a + 1..].to_owned();
                    let srg_id = srg_path[b + 1..].to_owned();
                    field_obf.insert(srg_id, (obf_class, obf_field));
                }
            }
            ["MD:", obf_path, obf_desc, srg_path, _] => {
                if let (Some(a), Some(b)) = (obf_path.rfind('/'), srg_path.rfind('/')) {
                    let obf_class = obf_path[..a].to_owned();
                    let obf_method = obf_path[a + 1..].to_owned();
                    let srg_id = srg_path[b + 1..].to_owned();
                    method_obf.insert(srg_id, (obf_class, obf_method, obf_desc.to_string()));
                }
            }
            _ => {}
        }
    }

    SrgMaps {
        obf_to_srg_class,
        field_obf,
        method_obf,
    }
}

// CSV parsing

fn parse_csv_names(content: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for line in content.lines().skip(1) {
        let mut parts = line.splitn(4, ',');
        let searge = match parts.next() {
            Some(s) => s,
            None => continue,
        };
        let name = match parts.next() {
            Some(s) => s,
            None => continue,
        };
        if !name.is_empty() {
            map.insert(searge.to_owned(), name.to_owned());
        }
    }
    map
}

// Mojang format (1.13+)

fn parse_tsrg2(
    content: &str,
) -> (
    HashMap<String, String>,                   // obf → srg_class
    HashMap<String, (String, String)>,         // srg_field_id → (obf_class, obf_field)
    HashMap<String, (String, String, String)>, // srg_method_id → (obf_class, obf_method, obf_desc)
) {
    let mut class_map = HashMap::new();
    let mut field_map = HashMap::new();
    let mut method_map = HashMap::new();
    let mut cur_class_obf = String::new();
    let mut _cur_method_obf: Option<(String, String)> = None;

    for line in content.lines() {
        let is_class = !line.starts_with('\t');
        let is_param = line.starts_with("\t\t");
        let trimmed = line.trim();

        if is_class {
            _cur_method_obf = None;
            let parts: Vec<&str> = trimmed.split_whitespace().collect();
            if parts.len() >= 2 {
                cur_class_obf = parts[0].to_owned();
                class_map.insert(parts[0].to_owned(), parts[1].to_owned());
            }
        } else if !is_param && trimmed != "static" {
            let parts: Vec<&str> = trimmed.split_whitespace().collect();
            if parts.len() >= 3 && parts[1].starts_with('(') {
                // method line
                if let Some(srg_id) = parts.get(2) {
                    method_map.insert(
                        srg_id.to_string(),
                        (
                            cur_class_obf.clone(),
                            parts[0].to_owned(),
                            parts[1].to_owned(),
                        ),
                    );
                    _cur_method_obf = Some((parts[0].to_owned(), parts[1].to_owned()));
                }
            } else if parts.len() >= 2 && !parts[0].starts_with('(') {
                // field line
                _cur_method_obf = None;
                if let Some(srg_id) = parts.get(1) {
                    field_map.insert(
                        srg_id.to_string(),
                        (cur_class_obf.clone(), parts[0].to_owned()),
                    );
                }
            }
        }
    }

    (class_map, field_map, method_map)
}

fn parse_proguard(
    content: &str,
) -> (
    HashMap<String, String>,                  // obf_class → mojang_name (slashes)
    HashMap<String, HashMap<String, String>>, // obf_class → obf_field → mojang_name
    HashMap<String, HashMap<(String, String), String>>, // obf_class → (obf_method, obf_desc) → mojang_name
) {
    let mut class_map = HashMap::new();
    let mut field_names: HashMap<String, HashMap<String, String>> = HashMap::new();
    let mut method_names: HashMap<String, HashMap<(String, String), String>> = HashMap::new();
    let mut cur_obf = String::new();

    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }

        if !line.starts_with(' ') && line.contains(" -> ") {
            let mut parts = trimmed.splitn(2, " -> ");
            let mojang = parts.next().unwrap_or("").replace('.', "/");
            let obf = parts
                .next()
                .unwrap_or("")
                .trim_end_matches(':')
                .replace('.', "/");
            class_map.insert(obf.clone(), mojang);
            cur_obf = obf;
        } else if line.starts_with("    ") {
            let inner = &line[4..];
            if let Some(sep) = inner.find(" -> ") {
                let left = inner[..sep].trim();
                let right = inner[sep + 4..].trim();
                if left.contains('(') {
                    // method
                    if let Some((mname, desc)) = parse_proguard_method(left) {
                        method_names
                            .entry(cur_obf.clone())
                            .or_default()
                            .entry((right.to_owned(), desc))
                            .or_insert(mname);
                    }
                } else {
                    // field
                    let fname = left.split_whitespace().last().unwrap_or("");
                    if !fname.is_empty() && !fname.starts_with('$') {
                        field_names
                            .entry(cur_obf.clone())
                            .or_default()
                            .entry(right.to_owned())
                            .or_insert_with(|| fname.to_owned());
                    }
                }
            }
        }
    }

    (class_map, field_names, method_names)
}

fn parse_proguard_method(raw: &str) -> Option<(String, String)> {
    // strip line numbers like "1:5:void method(...) -> obf"
    let s = {
        let b = raw.as_bytes();
        let mut i = 0;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i > 0 && i < b.len() && b[i] == b':' {
            let rest = &raw[i + 1..];
            let rb = rest.as_bytes();
            let mut j = 0;
            while j < rb.len() && rb[j].is_ascii_digit() {
                j += 1;
            }
            if j > 0 && j < rb.len() && rb[j] == b':' {
                &rest[j + 1..]
            } else {
                raw
            }
        } else {
            raw
        }
    };

    let paren = s.find('(')?;
    let before = s[..paren].trim();
    let after = &s[paren + 1..];
    let close = after.rfind(')')?;
    let params_str = &after[..close];

    let tokens: Vec<&str> = before.split_whitespace().collect();
    if tokens.len() < 2 {
        return None;
    }
    let method_name = tokens.last()?.to_string();
    if matches!(method_name.as_str(), "<init>" | "<clinit>") {
        return None;
    }
    let ret_type = tokens[..tokens.len() - 1].join(" ");

    let params_jvm: String = if params_str.trim().is_empty() {
        String::new()
    } else {
        params_str
            .split(',')
            .map(|p| to_jvm_type(p.trim()))
            .collect()
    };

    Some((
        method_name,
        format!("({}){}", params_jvm, to_jvm_type(&ret_type)),
    ))
}

fn to_jvm_type(t: &str) -> String {
    if t.ends_with("...") {
        return format!("[{}", to_jvm_type(&t[..t.len() - 3]));
    }
    if t.ends_with("[]") {
        return format!("[{}", to_jvm_type(&t[..t.len() - 2]));
    }
    match t {
        "void" => "V".into(),
        "boolean" => "Z".into(),
        "byte" => "B".into(),
        "char" => "C".into(),
        "short" => "S".into(),
        "int" => "I".into(),
        "long" => "J".into(),
        "float" => "F".into(),
        "double" => "D".into(),
        _ => format!("L{};", t.replace('.', "/")),
    }
}

// TOML Output

fn short_name(srg_path: &str) -> String {
    srg_path
        .replace('/', ".")
        .split('.')
        .last()
        .unwrap_or(srg_path)
        .to_owned()
}

fn read(dir: &str, file: &str) -> Option<String> {
    fs::read_to_string(format!("{}/{}", dir, file)).ok()
}

fn build_toml_csv(version: &str, input_dir: &str) -> String {
    let srg_content = read(input_dir, "joined.srg").expect("joined.srg not found");
    let field_names = read(input_dir, "fields.csv")
        .map(|c| parse_csv_names(&c))
        .unwrap_or_default();
    let method_names = read(input_dir, "methods.csv")
        .map(|c| parse_csv_names(&c))
        .unwrap_or_default();

    let maps = parse_joined_srg(&srg_content);

    // obf_class → short class name
    let obf_to_short: HashMap<String, String> = maps
        .obf_to_srg_class
        .iter()
        .map(|(obf, srg)| (obf.clone(), short_name(srg)))
        .collect();

    // class_short → vec<(human, obf_field)>
    let mut fields_by_class: HashMap<String, Vec<(String, String)>> = HashMap::new();
    for (srg_id, (obf_class, obf_field)) in &maps.field_obf {
        let human = field_names
            .get(srg_id)
            .cloned()
            .unwrap_or_else(|| srg_id.clone());
        let cls = obf_to_short
            .get(obf_class)
            .cloned()
            .unwrap_or_else(|| obf_class.clone());
        fields_by_class
            .entry(cls)
            .or_default()
            .push((human, obf_field.clone()));
    }

    // class_short → vec<(human, obf_method, obf_desc)>
    let mut methods_by_class: HashMap<String, Vec<(String, String, String)>> = HashMap::new();
    for (srg_id, (obf_class, obf_method, obf_desc)) in &maps.method_obf {
        let human = method_names
            .get(srg_id)
            .cloned()
            .unwrap_or_else(|| srg_id.clone());
        let cls = obf_to_short
            .get(obf_class)
            .cloned()
            .unwrap_or_else(|| obf_class.clone());
        methods_by_class.entry(cls).or_default().push((
            human,
            obf_method.clone(),
            obf_desc.clone(),
        ));
    }

    let mut out = format!(
        "# Auto-generated by mongoose mapper\n\
         # Source: CSV/MCP format\n\n\
         [version]\nid = \"{}\"\n\n",
        version
    );

    // [classes]
    out.push_str("[classes]\n");
    let mut class_list: Vec<(String, String)> = maps
        .obf_to_srg_class
        .iter()
        .map(|(obf, srg)| (short_name(srg), obf.clone()))
        .collect();
    class_list.sort_by(|a, b| a.0.cmp(&b.0));
    for (short, obf) in &class_list {
        out.push_str(&format!("{} = \"{}\"\n", short, obf));
    }
    out.push('\n');

    // [fields.ClassName]
    let mut fclasses: Vec<String> = fields_by_class.keys().cloned().collect();
    fclasses.sort();
    for cls in &fclasses {
        out.push_str(&format!("[fields.{}]\n", cls));
        let mut entries = fields_by_class[cls].clone();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        for (human, obf) in &entries {
            out.push_str(&format!("{} = \"{}\"\n", human, obf));
        }
        out.push('\n');
    }

    // [methods.ClassName]
    let mut mclasses: Vec<String> = methods_by_class.keys().cloned().collect();
    mclasses.sort();
    for cls in &mclasses {
        out.push_str(&format!("[methods.{}]\n", cls));
        let mut entries = methods_by_class[cls].clone();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        for (human, obf_name, obf_desc) in &entries {
            out.push_str(&format!(
                "{} = {{ name = \"{}\", sig = \"{}\" }}\n",
                human, obf_name, obf_desc
            ));
        }
        out.push('\n');
    }

    out
}

fn build_toml_mojang(version: &str, input_dir: &str) -> String {
    let tsrg_content = read(input_dir, "joined.tsrg").expect("joined.tsrg not found");
    let client_content =
        read(input_dir, "client_mappings.txt").expect("client_mappings.txt not found");

    let (_tsrg_class, tsrg_fields, tsrg_methods) = parse_tsrg2(&tsrg_content);
    let (class_map, client_fields, client_methods) = parse_proguard(&client_content);

    let obf_to_mojang: HashMap<String, String> = class_map.clone();

    let mut out = format!(
        "# Auto-generated by mongoose mapper\n\
         # Source: Mojang mappings format\n\n\
         [version]\nid = \"{}\"\n\n",
        version
    );

    // [classes]
    out.push_str("[classes]\n");
    let mut class_list: Vec<(String, String)> = obf_to_mojang
        .iter()
        .map(|(obf, moj)| (short_name(moj), obf.clone()))
        .collect();
    class_list.sort_by(|a, b| a.0.cmp(&b.0));
    for (short, obf) in &class_list {
        out.push_str(&format!("{} = \"{}\"\n", short, obf));
    }
    out.push('\n');

    // Build fields per class
    let mut fields_by_class: HashMap<String, Vec<(String, String)>> = HashMap::new();
    for (srg_id, (obf_class, obf_field)) in &tsrg_fields {
        let mojang_name = client_fields
            .get(obf_class)
            .and_then(|m| m.get(obf_field))
            .cloned()
            .unwrap_or_else(|| srg_id.clone());
        let cls_short = obf_to_mojang
            .get(obf_class)
            .map(|s| short_name(s))
            .unwrap_or_else(|| obf_class.clone());
        fields_by_class
            .entry(cls_short)
            .or_default()
            .push((mojang_name, obf_field.clone()));
    }

    // Build methods per class
    let mut methods_by_class: HashMap<String, Vec<(String, String, String)>> = HashMap::new();
    for (srg_id, (obf_class, obf_method, obf_desc)) in &tsrg_methods {
        let mojang_name = client_methods
            .get(obf_class)
            .and_then(|m| m.get(&(obf_method.clone(), obf_desc.clone())))
            .cloned()
            .unwrap_or_else(|| srg_id.clone());
        let cls_short = obf_to_mojang
            .get(obf_class)
            .map(|s| short_name(s))
            .unwrap_or_else(|| obf_class.clone());
        methods_by_class.entry(cls_short).or_default().push((
            mojang_name,
            obf_method.clone(),
            obf_desc.clone(),
        ));
    }

    let mut fclasses: Vec<String> = fields_by_class.keys().cloned().collect();
    fclasses.sort();
    for cls in &fclasses {
        out.push_str(&format!("[fields.{}]\n", cls));
        let mut entries = fields_by_class[cls].clone();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        for (human, obf) in &entries {
            out.push_str(&format!("{} = \"{}\"\n", human, obf));
        }
        out.push('\n');
    }

    let mut mclasses: Vec<String> = methods_by_class.keys().cloned().collect();
    mclasses.sort();
    for cls in &mclasses {
        out.push_str(&format!("[methods.{}]\n", cls));
        let mut entries = methods_by_class[cls].clone();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        for (human, obf_name, obf_desc) in &entries {
            out.push_str(&format!(
                "{} = {{ name = \"{}\", sig = \"{}\" }}\n",
                human, obf_name, obf_desc
            ));
        }
        out.push('\n');
    }

    out
}

// Entry Point

fn main() {
    let args: Vec<String> = std::env::args().collect();

    let mut version = "1.8.9".to_owned();
    let mut input_dir = ".".to_owned();
    let mut output = None::<String>;
    let mut format = "csv".to_owned();

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--version" | "-v" => {
                version = args.get(i + 1).cloned().unwrap_or(version);
                i += 2;
            }
            "--input" | "-i" => {
                input_dir = args.get(i + 1).cloned().unwrap_or(input_dir);
                i += 2;
            }
            "--output" | "-o" => {
                output = args.get(i + 1).cloned();
                i += 2;
            }
            "--format" | "-f" => {
                format = args.get(i + 1).cloned().unwrap_or(format);
                i += 2;
            }
            "--help" | "-h" => {
                println!(
                    "Usage: mapper [options]\n\
                     \n\
                     Options:\n\
                     \x20 -v, --version <ver>    Minecraft version (default: 1.8.9)\n\
                     \x20 -i, --input <dir>      Directory with mapping files (default: .)\n\
                     \x20 -o, --output <file>    Output path (default: mappings/<ver>.toml)\n\
                     \x20 -f, --format <fmt>     csv or mojang (default: csv)\n\
                     \n\
                     CSV format files (legacy, e.g. 1.8.9):\n\
                     \x20 joined.srg, fields.csv, methods.csv\n\
                     \x20 Download: http://www.modcoderpack.com//\n\
                     \n\
                     Mojang format files (1.13+):\n\
                     \x20 joined.tsrg, client_mappings.txt"
                );
                return;
            }
            _ => {
                i += 1;
            }
        }
    }

    let output_path = output.unwrap_or_else(|| format!("mappings/{}.toml", version));

    if let Some(parent) = std::path::Path::new(&output_path).parent() {
        if !parent.as_os_str().is_empty() {
            let _ = fs::create_dir_all(parent);
        }
    }

    let content = match format.as_str() {
        "csv" => build_toml_csv(&version, &input_dir),
        "mojang" => build_toml_mojang(&version, &input_dir),
        other => {
            eprintln!("unknown format: {}", other);
            return;
        }
    };

    fs::write(&output_path, &content).expect("failed to write output");
    println!("written {} bytes to {}", content.len(), output_path);
}
