// Builds whisper.cpp from third_party/ with CMake, plus a tiny C shim so Rust
// only needs a few plain functions (no generated bindings, no libclang).

use std::path::PathBuf;

/// Finds CMake: $CMAKE, then PATH, then the copy bundled with Visual Studio.
fn find_cmake() {
    if std::env::var_os("CMAKE").is_some() || std::process::Command::new("cmake").arg("--version").output().is_ok() {
        return;
    }
    let vswhere = r"C:\Program Files (x86)\Microsoft Visual Studio\Installer\vswhere.exe";
    if let Ok(out) = std::process::Command::new(vswhere).args(["-latest", "-products", "*", "-property", "installationPath"]).output() {
        let base = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let exe = PathBuf::from(base).join(r"Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin\cmake.exe");
        if exe.exists() {
            std::env::set_var("CMAKE", exe);
        }
    }
}

fn main() {
    find_cmake();
    let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../third_party/whisper.cpp");
    let mut cfg = cmake::Config::new(&root);
    cfg.define("BUILD_SHARED_LIBS", "OFF")
        .define("WHISPER_BUILD_TESTS", "OFF")
        .define("WHISPER_BUILD_EXAMPLES", "OFF")
        .define("WHISPER_ALL_WARNINGS", "OFF")
        .define("GGML_OPENMP", "OFF")
        .define("GGML_CUDA", "OFF")
        // Debug whisper is far too slow to use; always optimize it.
        .profile("Release");
    let dst = cfg.build();
    println!("cargo:rustc-link-search=native={}", dst.join("lib").display());
    println!("cargo:rustc-link-search=native={}", dst.join("build/src/Release").display());
    println!("cargo:rustc-link-search=native={}", dst.join("build/ggml/src/Release").display());
    println!("cargo:rustc-link-lib=static=whisper");
    println!("cargo:rustc-link-lib=static=ggml");

    cc::Build::new().file("src/shim.c").include(root.join("include")).include(root.join("ggml/include")).opt_level(2).compile("ditto_whisper_shim");
    println!("cargo:rerun-if-changed=src/shim.c");
    println!("cargo:rerun-if-changed=build.rs");
}
