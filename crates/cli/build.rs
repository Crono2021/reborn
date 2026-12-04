use std::{env, fs, path::PathBuf};

fn main() -> std::io::Result<()> {
    if env::var_os("CARGO_FEATURE_WEB").is_none() {
        return Ok(());
    }

    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("manifest directory"));
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("output directory"));
    let dist = manifest.join("../../apps/desktop/dist");
    println!("cargo:rerun-if-changed={}", dist.display());
    let folder = if dist.join("index.html").is_file() {
        dist
    } else {
        let empty = out.join("empty-web-dist");
        fs::create_dir_all(&empty)?;
        empty
    };

    fs::write(
        out.join("web_assets.rs"),
        format!("#[derive(rust_embed::RustEmbed)]\n#[folder = {folder:?}]\nstruct Assets;\n"),
    )
}
