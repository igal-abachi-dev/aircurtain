use std::{env, fs, path::PathBuf};

fn main() -> std::io::Result<()> {
    let dist = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("dist");
    fs::create_dir_all(&dist)?;
    let mut state = 0x404a8b793e277ab1_u64;
    let bundle: Vec<u8> = (0..500_000)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state as u8
        })
        .collect();
    fs::write(dist.join("bundle.js"), bundle)?;
    println!("cargo:rustc-env=AC_SIZE_DIST={}", dist.display());
    println!("cargo:rerun-if-changed=build.rs");
    Ok(())
}
