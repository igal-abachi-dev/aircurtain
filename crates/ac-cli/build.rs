//! Embeds THIRD-PARTY-NOTICES.txt (or a placeholder) for `aircurtain licenses`.

use std::{env, fs, path::PathBuf};

fn main() {
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default()).join("../..");
    let notices = root.join("THIRD-PARTY-NOTICES.txt");
    println!("cargo::rerun-if-changed={}", notices.display());
    let text = fs::read_to_string(&notices).unwrap_or_else(|_| {
        "Third-party notices not generated; run `cargo xtask notices`.\n".into()
    });
    let out =
        PathBuf::from(env::var_os("OUT_DIR").unwrap_or_default()).join("THIRD-PARTY-NOTICES.txt");
    if let Err(error) = fs::write(&out, text) {
        println!("cargo::warning=cannot write {}: {error}", out.display());
    }
}
