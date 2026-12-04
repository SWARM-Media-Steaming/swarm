use quote::ToTokens;
use std::{env, fs, path::PathBuf};

fn main() {
    let gui = "../../../../apps/server/src/gui.rs";
    println!("cargo:rerun-if-changed={gui}");
    let source = fs::read_to_string(gui).unwrap();
    let syntax = syn::parse_file(&source).unwrap();
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap());

    // Keep each production command's complete body, including its locks and
    // awaits. The fixture supplies the desktop handle and the worker lifecycle.
    for name in [
        "set_local_credits_detection_enabled",
        "generate_subtitles_for_entry",
    ] {
        let body = syntax
            .items
            .iter()
            .find_map(|item| match item {
                syn::Item::Fn(function) if function.sig.ident == name => Some(&function.block),
                _ => None,
            })
            .expect("desktop settings command missing");
        fs::write(
            output.join(format!("{name}.rs")),
            body.to_token_stream().to_string(),
        )
        .unwrap();
    }
}
