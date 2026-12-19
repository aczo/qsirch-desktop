//! Embed the Windows application icon (and Cargo metadata) into the
//! executable.
//!
//! Gated on the *target* platform, so the icon is embedded both for native
//! Windows builds and for cross-compiles from other hosts.
//!
//! For GNU targets the resource object is compiled with the mingw `windres`
//! and linked directly: resource objects carry no symbols, so a linker never
//! pulls them out of an archive member (which is what winres's own `-lresource`
//! linking relies on) — hence winres is used here only to generate the `.rc`.
//! For MSVC targets winres drives the platform toolkit itself.

use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=packaging/windows/qsirch-search.ico");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    // Absolute path with forward slashes: both windres and rc.exe accept "/",
    // and a relative path would not resolve from the toolkit working
    // directory winres runs resource compilers in.
    let manifest_dir = env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR not set");
    let icon = format!("{manifest_dir}/packaging/windows/qsirch-search.ico").replace('\\', "/");

    let mut res = winres::WindowsResource::new();
    res.set_icon(&icon);

    match env::var("CARGO_CFG_TARGET_ENV").as_deref() {
        Ok("gnu") => {
            let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
            let rc = out.join("resource.rc");
            res.write_resource_file(&rc).expect("failed to write resource.rc");

            // On a Windows host the mingw tools are on PATH; on cross-compile
            // hosts they are typically only available target-prefixed
            // (x86_64-pc-windows-gnu -> x86_64-w64-mingw32-).
            let windres = if cfg!(windows) {
                "windres".to_string()
            } else {
                let arch = env::var("TARGET")
                    .ok()
                    .and_then(|t| t.split('-').next().map(str::to_string))
                    .expect("cannot derive target arch from TARGET");
                format!("{arch}-w64-mingw32-windres")
            };

            let obj = out.join("resource.o");
            let status = Command::new(&windres)
                .arg("-I")
                .arg(&manifest_dir)
                .arg(&rc)
                .arg(&obj)
                .status()
                .unwrap_or_else(|e| panic!("failed to run {windres}: {e}"));
            assert!(status.success(), "{windres} failed to compile the resource file");

            println!("cargo:rustc-link-arg={}", obj.display());
        }
        _ => {
            // MSVC (and anything else): let winres drive the platform toolkit.
            res.compile().expect("failed to embed the Windows icon");
        }
    }
}