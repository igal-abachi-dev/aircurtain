//! Picks the UI bundle to embed (ADR-0005): `ui/dist` when it has been built, else a
//! generated placeholder page, so `cargo build` works without Node.

use std::{env, fs, path::PathBuf};

fn main() {
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default());
    let dist = manifest.join("..").join("..").join("ui").join("dist");
    println!("cargo:rerun-if-changed={}", dist.display());
    let root = if dist.join("index.html").is_file() {
        dist
    } else {
        let placeholder =
            PathBuf::from(env::var_os("OUT_DIR").unwrap_or_default()).join("ui-placeholder");
        let page = "<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\"><title>aircurtain</title></head>\n<body style=\"font-family: system-ui, sans-serif; margin: 3rem\">\n<h1>aircurtain</h1>\n<p>UI not built: run <code>cargo xtask build-ui</code>, then rebuild.</p>\n</body></html>\n";
        if let Err(error) = fs::create_dir_all(&placeholder)
            .and_then(|()| fs::write(placeholder.join("index.html"), page))
        {
            println!("cargo:warning=could not write the UI placeholder: {error}");
        }
        placeholder
    };
    println!("cargo:rustc-env=AIRCURTAIN_EMBED_ROOT={}", root.display());
}
