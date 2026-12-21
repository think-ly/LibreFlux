//! Sets `cfg(freedesktop)` for Linux and the BSDs (unix, but not macOS), and
//! gives the Windows build its icon (shown in Explorer, the Start menu and
//! Installed apps), using MinGW's windres

use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/io.github.think_ly.LibreFlux.ico");
    println!("cargo::rustc-check-cfg=cfg(freedesktop)");
    let os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if env::var("CARGO_CFG_TARGET_FAMILY").is_ok_and(|f| f.split(',').any(|f| f == "unix"))
        && os != "macos"
    {
        println!("cargo:rustc-cfg=freedesktop");
    }
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let icon = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap())
        .join("assets/io.github.think_ly.LibreFlux.ico");
    let rc = out.join("libreflux.rc");
    let version = env::var("CARGO_PKG_VERSION").unwrap();
    let commas = format!("{},0", version.replace('.', ","));
    std::fs::write(
        &rc,
        format!(
            "1 ICON \"{}\"\n\
             1 VERSIONINFO\nFILEVERSION {commas}\nPRODUCTVERSION {commas}\nBEGIN\n\
             BLOCK \"StringFileInfo\"\nBEGIN\nBLOCK \"040904B0\"\nBEGIN\n\
             VALUE \"FileDescription\", \"LibreFlux\"\n\
             VALUE \"ProductName\", \"LibreFlux\"\n\
             VALUE \"FileVersion\", \"{version}\"\n\
             VALUE \"ProductVersion\", \"{version}\"\n\
             END\nEND\n\
             BLOCK \"VarFileInfo\"\nBEGIN\nVALUE \"Translation\", 0x409, 1200\nEND\nEND\n",
            icon.display().to_string().replace('\\', "/")
        ),
    )
    .unwrap();
    let windres = env::var("WINDRES").unwrap_or_else(|_| "x86_64-w64-mingw32-windres".into());
    let obj = out.join("libreflux-res.o");
    match Command::new(&windres)
        .arg(&rc)
        .arg("-O")
        .arg("coff")
        .arg("-o")
        .arg(&obj)
        .status()
    {
        Ok(s) if s.success() => println!("cargo:rustc-link-arg-bins={}", obj.display()),
        _ => println!("cargo:warning=couldn't run {windres}; the .exe will have no icon"),
    }
}
