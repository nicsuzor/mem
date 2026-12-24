use std::env;
use std::fs;
use std::path::{Path, PathBuf};

struct RawResource {
    uri: String,
    name: String,
    description: String,
    content: String,
}

fn main() {
    // Embed short git commit SHA (with -dirty suffix if uncommitted changes exist)
    let hash = env::var("BUILD_GIT_HASH").unwrap_or_else(|_| {
        std::process::Command::new("git")
            .args([
                "describe",
                "--always",
                "--dirty",
                "--abbrev=7",
                "--exclude=*",
            ])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|| "unknown".to_string())
    });
    println!("cargo:rustc-env=BUILD_GIT_HASH={}", hash.trim());

    // Rerun when commits change
    println!("cargo:rerun-if-changed=.git/HEAD");
    println!("cargo:rerun-if-changed=.git/index");

    generate_instructions();
}

fn generate_instructions() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let instructions_dir = manifest_dir.join("instructions");
    println!("cargo:rerun-if-changed=instructions");

    if !instructions_dir.is_dir() {
        panic!(
            "Expected instructions directory at {}",
            instructions_dir.display()
        );
    }

    let mut md_files = Vec::new();
    collect_markdown_files(&instructions_dir, &instructions_dir, &mut md_files);

    let mut resources = Vec::with_capacity(md_files.len());
    let mut instructions_md: Option<String> = None;

    for (rel_path, abs_path) in md_files {
        println!("cargo:rerun-if-changed={}", abs_path.display());

        let content = fs::read_to_string(&abs_path)
            .unwrap_or_else(|e| panic!("Failed to read {}: {e}", abs_path.display()));

        let rel_no_ext = rel_path
            .strip_suffix(".md")
            .expect("collected files must end with .md");

        let (name, description, body) = parse_frontmatter(&content, &abs_path);

        let uri = if rel_path == "instructions.md" {
            instructions_md = Some(body.to_string());
            "pkb://instructions".to_string()
        } else {
            format!("pkb://{rel_no_ext}")
        };

        resources.push(RawResource {
            uri,
            name,
            description,
            content: body.to_string(),
        });
    }

    let instructions_md = instructions_md.expect("instructions/instructions.md must exist");

    // Deterministic sorted order by URI.
    resources.sort_by(|a, b| a.uri.cmp(&b.uri));

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let dest = out_dir.join("instructions_generated.rs");

    let mut out = String::new();
    out.push_str("#[derive(Debug, Clone, Copy, PartialEq, Eq)]\n");
    out.push_str("pub struct InstructionResource {\n");
    out.push_str("    pub uri: &'static str,\n");
    out.push_str("    pub name: &'static str,\n");
    out.push_str("    pub description: &'static str,\n");
    out.push_str("    pub content: &'static str,\n");
    out.push_str("}\n\n");
    out.push_str(&format!(
        "pub const INSTRUCTIONS_MD: &str = {instructions_md:?};\n\n"
    ));
    out.push_str("pub const INSTRUCTION_RESOURCES: &[InstructionResource] = &[\n");
    for res in &resources {
        out.push_str("    InstructionResource {\n");
        out.push_str(&format!("        uri: {:?},\n", res.uri));
        out.push_str(&format!("        name: {:?},\n", res.name));
        out.push_str(&format!("        description: {:?},\n", res.description));
        out.push_str(&format!("        content: {:?},\n", res.content));
        out.push_str("    },\n");
    }
    out.push_str("];\n");

    fs::write(&dest, out).unwrap_or_else(|e| panic!("Failed to write {}: {e}", dest.display()));
}

fn collect_markdown_files(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("Failed to read {}: {e}", dir.display()))
        .map(|entry| {
            entry
                .unwrap_or_else(|e| panic!("Failed to read entry in {}: {e}", dir.display()))
                .path()
        })
        .collect();
    entries.sort();

    for path in entries {
        if path.is_dir() {
            println!("cargo:rerun-if-changed={}", path.display());
            collect_markdown_files(root, &path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("md") {
            let rel = path
                .strip_prefix(root)
                .expect("path must be under root")
                .to_string_lossy()
                .replace('\\', "/");
            out.push((rel, path));
        }
    }
}

fn parse_frontmatter<'a>(content: &'a str, path: &Path) -> (String, String, &'a str) {
    let Some(rest) = content
        .strip_prefix("---\n")
        .or_else(|| content.strip_prefix("---\r\n"))
    else {
        panic!(
            "{}: missing required YAML frontmatter opening '---'",
            path.display()
        );
    };

    let mut fm_end = None;
    let mut offset = 0usize;
    for line in rest.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed == "---" {
            fm_end = Some((offset, offset + line.len()));
            break;
        }
        offset += line.len();
    }

    let Some((yaml_end, body_start)) = fm_end else {
        panic!(
            "{}: missing closing '---' for YAML frontmatter",
            path.display()
        );
    };

    let yaml = &rest[..yaml_end];
    let body = rest[body_start..].trim_start_matches(['\r', '\n']);

    let doc: serde_yaml::Value = serde_yaml::from_str(yaml)
        .unwrap_or_else(|e| panic!("{}: invalid YAML frontmatter: {e}", path.display()));
    let mapping = doc
        .as_mapping()
        .unwrap_or_else(|| panic!("{}: YAML frontmatter must be a mapping", path.display()));

    let name = required_frontmatter_string(mapping, "name", path);
    let description = required_frontmatter_string(mapping, "description", path);

    (name, description, body)
}

fn required_frontmatter_string(
    mapping: &serde_yaml::Mapping,
    field: &str,
    path: &Path,
) -> String {
    let Some(val) = mapping.get(serde_yaml::Value::String(field.to_string())) else {
        panic!(
            "{}: YAML frontmatter missing required field '{field}'",
            path.display()
        );
    };
    let Some(s) = val.as_str() else {
        panic!(
            "{}: YAML frontmatter field '{field}' must be a string",
            path.display()
        );
    };
    let trimmed = s.trim();
    if trimmed.is_empty() {
        panic!(
            "{}: YAML frontmatter field '{field}' must be non-empty",
            path.display()
        );
    }
    trimmed.to_string()
}
