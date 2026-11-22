use std::{env, path::PathBuf, process::Command};
fn run(cmd: &mut Command) {
    let status = cmd.status().expect("빌드 도구를 시작할 수 없습니다");
    assert!(status.success(), "원본 복원 코어 빌드 실패");
}
fn recovered() {
    let target = env::var("TARGET").unwrap();
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    for p in [
        "recovered/recovered_core.cpp",
        "recovered/recovered_ard_crypto.cpp",
        "recovered/recovered_core.h",
        "recovered/recovered_hdr.hpp",
        "recovered/unicode_numeric.hpp",
    ] {
        println!("cargo:rerun-if-changed={p}");
    }
    let windows = target.contains("windows-gnu");
    let compiler = if windows {
        "x86_64-w64-mingw32-g++"
    } else {
        "clang++"
    };
    for (i, source) in [
        "recovered/recovered_core.cpp",
        "recovered/recovered_ard_crypto.cpp",
    ]
    .iter()
    .enumerate()
    {
        let mut c = Command::new(compiler);
        c.args([
            "-std=c++17",
            "-O2",
            "-fPIC",
            "-Irecovered",
            "-c",
            source,
            "-o",
        ])
        .arg(out.join(format!("recovered{i}.o")));
        if !windows {
            c.args([
                "-I/opt/homebrew/opt/openssl@3/include",
                "-Wno-deprecated-declarations",
            ]);
        }
        run(&mut c);
    }
    let archive = out.join("libScreenSharingRecovered.a");
    let mut ar = Command::new(if windows {
        "x86_64-w64-mingw32-ar"
    } else {
        "ar"
    });
    ar.arg("crs")
        .arg(&archive)
        .arg(out.join("recovered0.o"))
        .arg(out.join("recovered1.o"));
    run(&mut ar);
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=ScreenSharingRecovered");
    if windows {
        for lib in ["libstdc++.a", "libgcc_eh.a", "libwinpthread.a"] {
            let p = Command::new(compiler)
                .arg(format!("-print-file-name={lib}"))
                .output()
                .unwrap();
            let s = String::from_utf8(p.stdout).unwrap();
            let path = PathBuf::from(s.trim());
            println!(
                "cargo:rustc-link-search=native={}",
                path.parent().unwrap().display()
            );
        }
        println!("cargo:rustc-link-lib=static=stdc++");
        println!("cargo:rustc-link-lib=static=gcc_eh");
        println!("cargo:rustc-link-lib=static=winpthread");
        println!("cargo:rustc-link-lib=dylib=bcrypt");
    } else {
        println!("cargo:rustc-link-lib=dylib=c++");
        println!("cargo:rustc-link-search=native=/opt/homebrew/opt/openssl@3/lib");
        println!("cargo:rustc-link-lib=dylib=crypto");
    }
}
fn resources() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    for p in ["res/app.rc", "res/app.manifest", "res/app.ico"] {
        println!("cargo:rerun-if-changed={p}");
    }
    let out = PathBuf::from(env::var("OUT_DIR").unwrap()).join("app_res.o");
    let status = Command::new("x86_64-w64-mingw32-windres")
        .args(["--input", "res/app.rc", "--output-format=coff", "--output"])
        .arg(&out)
        .status();
    if matches!(status,Ok(s)if s.success()) {
        println!("cargo:rustc-link-arg-bin=ScreenShare={}", out.display());
    } else {
        panic!("Windows 앱 리소스 빌드 실패");
    }
}
fn main() {
    recovered();
    resources();
}
