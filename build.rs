//! Embeds a Chrome/Chromium zip into the binary when `BUM_CHROME_ZIP` points at one.
//! Release CI downloads the right Chrome for each target and sets this variable,
//! so the shipped binary carries its own browser ("built-in Chrome").
use std::{env, fs, path::PathBuf};

fn main() {
    println!("cargo:rustc-env=BUM_TARGET={}", env::var("TARGET").unwrap());
    println!("cargo:rerun-if-env-changed=BUM_CHROME_ZIP");
    println!("cargo:rerun-if-env-changed=BUM_CHROME_ID");
    println!("cargo:rerun-if-env-changed=BUM_CHROME_EXE");
    let out = PathBuf::from(env::var("OUT_DIR").unwrap()).join("embedded_chrome.rs");

    let code = match env::var("BUM_CHROME_ZIP") {
        Ok(p) if !p.trim().is_empty() => {
            let path = fs::canonicalize(p.trim()).expect("BUM_CHROME_ZIP must point to an existing file");
            println!("cargo:rerun-if-changed={}", path.display());
            let size = fs::metadata(&path).unwrap().len();
            let id = env::var("BUM_CHROME_ID").unwrap_or_else(|_| format!("embedded-{size}"));
            let exe = env::var("BUM_CHROME_EXE").unwrap_or_default();
            format!(
                "pub static CHROME_ZIP: Option<&[u8]> = Some(include_bytes!(r#\"{}\"#));\n\
                 pub const CHROME_ID: &str = {:?};\n\
                 pub const CHROME_EXE: &str = {:?};\n",
                path.display(),
                id,
                exe
            )
        }
        _ => "pub static CHROME_ZIP: Option<&[u8]> = None;\n\
              pub const CHROME_ID: &str = \"\";\n\
              pub const CHROME_EXE: &str = \"\";\n"
            .to_string(),
    };
    fs::write(out, code).unwrap();

    println!("cargo:rerun-if-env-changed=BUM_CLOUDFLARED_BIN");
    let out = PathBuf::from(env::var("OUT_DIR").unwrap()).join("embedded_cloudflared.rs");
    let code = match env::var("BUM_CLOUDFLARED_BIN") {
        Ok(p) if !p.trim().is_empty() => {
            let path = fs::canonicalize(p.trim()).expect("BUM_CLOUDFLARED_BIN must point to an existing file");
            println!("cargo:rerun-if-changed={}", path.display());
            let id = format!("cloudflared-{}", fs::metadata(&path).unwrap().len());
            format!(
                "pub static CLOUDFLARED: Option<&[u8]> = Some(include_bytes!(r#\"{}\"#));\npub const CLOUDFLARED_ID: &str = {:?};\n",
                path.display(),
                id
            )
        }
        _ => "pub static CLOUDFLARED: Option<&[u8]> = None;\npub const CLOUDFLARED_ID: &str = \"\";\n".to_string(),
    };
    fs::write(out, code).unwrap();
}
