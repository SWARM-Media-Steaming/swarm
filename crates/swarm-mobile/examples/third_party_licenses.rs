//! Prints the licences of everything compiled into the iOS library, for an app
//! to show. Run by `scripts/build_ios_framework.sh`, through Cargo.

use serde_json::Value;
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

const TARGET: &str = "aarch64-apple-ios";

fn cargo(arguments: &[&str]) -> String {
    let cargo = std::env::var("CARGO").expect("run this with `cargo run`");
    let output = Command::new(cargo)
        .args(arguments)
        .arg("--locked")
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("cargo does not start");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

/// `name version` of each crate that ends up in the library. Build tools and
/// macros do not.
fn shipped() -> BTreeSet<String> {
    let tree = cargo(&[
        "tree",
        "--package",
        "swarm-mobile",
        "--edges",
        "normal,no-proc-macro",
        "--target",
        TARGET,
        "--prefix",
        "none",
    ]);
    let package = |line: &str| {
        let mut words = line.split(' ');
        Some(format!(
            "{} {}",
            words.next()?,
            words.next()?.strip_prefix('v')?
        ))
    };
    tree.lines().filter_map(package).collect()
}

fn license_texts(directory: &Path) -> Vec<String> {
    let is_license = |name: &str| {
        let name = name.to_ascii_uppercase();
        [
            "LICENSE",
            "LICENCE",
            "COPYING",
            "COPYRIGHT",
            "NOTICE",
            "UNLICENSE",
        ]
        .iter()
        .any(|start| name.starts_with(start))
    };
    let mut files: Vec<_> = std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_file() && is_license(&path.file_name().unwrap().to_string_lossy()))
        .collect();
    files.sort();
    files
        .iter()
        .map(|path| String::from_utf8_lossy(&std::fs::read(path).unwrap()).into_owned())
        .collect()
}

fn main() {
    let shipped = shipped();
    let metadata: Value = serde_json::from_str(&cargo(&[
        "metadata",
        "--format-version",
        "1",
        "--filter-platform",
        TARGET,
    ]))
    .unwrap();
    // Most of these are the same few texts, so each is printed once.
    let mut texts = Vec::new();
    println!("SWARM uses the following open-source software.\n");
    println!("The Rust standard library: MIT OR Apache-2.0, https://github.com/rust-lang/rust");
    for package in metadata["packages"].as_array().unwrap() {
        let field = |key: &str| package[key].as_str().unwrap_or_default();
        let id = format!("{} {}", field("name"), field("version"));
        // SWARM's own crates have no source.
        if !shipped.contains(&id) || package["source"].is_null() {
            continue;
        }
        let license = [field("license"), field("license_file")].join(" ");
        assert!(!license.trim().is_empty(), "{id} does not state a licence");
        let mut numbers = Vec::new();
        for text in license_texts(Path::new(field("manifest_path")).parent().unwrap()) {
            let text = text.trim().to_owned();
            let known = texts.iter().position(|known| *known == text);
            let index = known.unwrap_or_else(|| {
                texts.push(text);
                texts.len() - 1
            });
            numbers.push(format!("[{}]", index + 1));
        }
        let numbers = if numbers.is_empty() {
            String::new()
        } else {
            format!(" {}", numbers.join(" "))
        };
        println!("{id}: {}{numbers}, {}", license.trim(), field("repository"));
    }
    assert!(!texts.is_empty(), "found no dependencies");
    for (index, text) in texts.iter().enumerate() {
        println!("\n{}\n[{}]\n\n{text}", "=".repeat(72), index + 1);
    }
}
