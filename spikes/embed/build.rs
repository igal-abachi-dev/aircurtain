use std::{env, path::PathBuf};

fn main() {
    let ui = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("ui");
    let dist = ui.join("dist");
    let placeholder = ui.join("placeholder");
    println!("cargo:rerun-if-changed={}", dist.display());
    println!("cargo:rerun-if-changed={}", placeholder.display());
    let assets = if dist.join("index.html").is_file() {
        dist
    } else {
        placeholder
    };
    println!("cargo:rustc-env=AIRCURTAIN_EMBED_ROOT={}", assets.display());
}
