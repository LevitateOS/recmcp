//! Compile-time validation and bundling of the default `SHARED + VIEW` pages.

use std::env;
use std::fs;
use std::path::PathBuf;

include!("src/web_join.rs");

fn parse_entry(line: &str) -> Option<(&str, &str)> {
    let trimmed = line.trim();
    let rest = trimmed.strip_prefix("(\"")?;
    let (url, rest) = rest.split_once("\", include_bytes!(\"")?;
    let (rel, _) = rest.split_once("\")),")?;
    Some((url, rel))
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/web.rs");
    println!("cargo:rerun-if-changed=src/web_join.rs");

    let system = env::var_os("CARGO_FEATURE_SYSTEM").is_some();
    let manifest_dir =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let web_rs =
        fs::read_to_string(manifest_dir.join("src/web.rs")).expect("read src/web.rs");

    let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
    let mut active = false;
    let mut pending_cfg: Option<bool> = None;
    let mut in_table = false;

    for line in web_rs.lines() {
        let trimmed = line.trim();
        if !in_table {
            if trimmed == "#[cfg(not(feature = \"system\"))]" {
                pending_cfg = Some(!system);
            } else if trimmed == "#[cfg(feature = \"system\")]" {
                pending_cfg = Some(system);
            } else if trimmed.starts_with("pub static SHARED:") {
                active = true;
                in_table = true;
                pending_cfg = None;
            } else if trimmed.starts_with("pub static VIEW:") {
                active = pending_cfg.take().unwrap_or(true);
                in_table = true;
            }
            continue;
        }
        if trimmed == "];" {
            active = false;
            in_table = false;
            continue;
        }
        if !active {
            continue;
        }
        let Some((url, rel)) = parse_entry(trimmed) else {
            continue;
        };
        let rel_from_root = rel.strip_prefix("../").unwrap_or(rel);
        println!("cargo:rerun-if-changed={rel_from_root}");
        let full = manifest_dir.join(rel_from_root);
        let bytes =
            fs::read(&full).unwrap_or_else(|err| panic!("read {}: {err}", full.display()));
        entries.push((url.to_owned(), bytes));
    }

    assert!(
        !entries.is_empty(),
        "build.rs found no embedded web files in src/web.rs"
    );
    let files: BTreeMap<&str, &[u8]> = entries
        .iter()
        .map(|(url, bytes)| (url.as_str(), bytes.as_slice()))
        .collect();
    let html = bundle(&files).unwrap_or_else(|err| panic!("bundle default pages: {err}"));

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    fs::write(out_dir.join("default_pages.html"), html).expect("write default_pages.html");
}
