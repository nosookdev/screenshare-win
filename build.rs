//! Windows 대상일 때 매니페스트·아이콘·버전 정보를 실행 파일에 넣는다.

use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=res/app.rc");
    println!("cargo:rerun-if-changed=res/app.manifest");
    println!("cargo:rerun-if-changed=res/app.ico");
    println!("cargo:rerun-if-env-changed=CARGO_PKG_VERSION");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = PathBuf::from(env::var("OUT_DIR").unwrap()).join("app_res.o");
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let candidates: &[&str] = match arch.as_str() {
        "x86_64" => &["x86_64-w64-mingw32-windres", "windres"],
        "x86" => &["i686-w64-mingw32-windres", "windres"],
        _ => &["windres"],
    };
    for tool in candidates {
        let version = |part: &str| env::var(format!("CARGO_PKG_VERSION_{part}")).unwrap_or_else(|_| "0".into());
        let status = Command::new(tool)
            .arg("-D")
            .arg(format!("VER_MAJOR={}", version("MAJOR")))
            .arg("-D")
            .arg(format!("VER_MINOR={}", version("MINOR")))
            .arg("-D")
            .arg(format!("VER_PATCH={}", version("PATCH")))
            .args(["--input", "res/app.rc", "--output-format=coff", "--output"])
            .arg(&out)
            .status();
        if matches!(status, Ok(s) if s.success()) {
            // GUI 실행 파일에만 리소스를 붙인다.
            println!("cargo:rustc-link-arg-bin=ScreenShare={}", out.display());
            return;
        }
    }
    println!("cargo:warning=windres를 찾지 못해 아이콘·매니페스트 없이 빌드합니다");
}
