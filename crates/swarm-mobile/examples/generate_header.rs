//! Writes the C header for `src/ffi.rs`, comments included, to the path given.
//! Run by `scripts/build_ios_framework.sh`. An example and not a build script,
//! so that a build of the library itself does not depend on `cbindgen`.

use cbindgen::{Builder, Config, DocumentationStyle, Language};

fn main() {
    let path = std::env::args()
        .nth(1)
        .expect("usage: generate_header <path>");
    let config = Config {
        language: Language::C,
        cpp_compat: true,
        include_guard: Some("SWARM_MOBILE_H".into()),
        no_includes: true,
        sys_includes: vec!["stddef.h".into(), "stdint.h".into()],
        header: Some("/* Generated from crates/swarm-mobile/src/ffi.rs. */".into()),
        documentation_style: DocumentationStyle::C99,
        usize_is_size_t: true,
        ..Config::default()
    };
    let source = concat!(env!("CARGO_MANIFEST_DIR"), "/src/ffi.rs");
    let header = Builder::new()
        .with_config(config)
        .with_src(source)
        .generate();
    header
        .expect("src/ffi.rs has no C equivalent")
        .write_to_file(path);
}
