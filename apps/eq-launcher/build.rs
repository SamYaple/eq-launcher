#[cfg(windows)]
fn windows_icon() {
    use std::{env, fs, path::PathBuf, process::Command};

    println!("cargo::rerun-if-changed=compass.ico");
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    let rc = find_msvc_tools::find_windows_sdk(&arch)
        .expect("Windows SDK required")
        .path()
        .map(|dir| dir.join("rc.exe"))
        .find(|file| file.is_file())
        .expect("Windows resource compiler required");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::copy("compass.ico", out.join("compass.ico")).unwrap();
    fs::write(out.join("launcher.rc"), "1 ICON \"compass.ico\"\r\n").unwrap();
    let status = Command::new(rc)
        .current_dir(&out)
        .args(["/nologo", "/fo", "launcher.res", "launcher.rc"])
        .status()
        .expect("Run Windows resource compiler");
    assert!(status.success(), "Windows icon compilation failed");
    println!(
        "cargo::rustc-link-arg-bin=eq-launcher={}",
        out.join("launcher.res").display()
    );
}

fn main() {
    println!("cargo::rustc-check-cfg=cfg(embedded_notices)");
    println!("cargo::rerun-if-env-changed=EQ_LAUNCHER_NOTICES");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        #[cfg(windows)]
        if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
            windows_icon();
        }
        if let Some(file) = std::env::var_os("EQ_LAUNCHER_NOTICES") {
            println!("cargo::rerun-if-changed={}", file.to_string_lossy());
            println!("cargo::rustc-cfg=embedded_notices");
        }
    }
    println!("cargo::rerun-if-changed=build.rs");
    println!(
        "cargo::rustc-env=LAUNCHER_TARGET={}",
        std::env::var("TARGET").unwrap()
    );
}
