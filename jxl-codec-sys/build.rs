//! Builds libjxl from the sources `vendor.sh` copied into `libjxl/`, as
//! static libraries, and binds its C API.

use std::{env, path::PathBuf};

/// The static libraries, each before the ones it calls.
const LIBRARIES: [&str; 7] = [
    "jxl_threads",
    "jxl",
    "jxl_cms",
    "hwy",
    "brotlienc",
    "brotlidec",
    "brotlicommon",
];

fn main() {
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("Cargo sets it"));
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo sets it"));
    let target_os = env::var("CARGO_CFG_TARGET_OS").expect("Cargo sets it");
    let target_env = env::var("CARGO_CFG_TARGET_ENV").expect("Cargo sets it");
    // Rust's choice of MSVC's C runtime, or the static one the `static-crt`
    // feature asks for.
    let crt_static = env::var("CARGO_CFG_TARGET_FEATURE")
        .is_ok_and(|features| features.split(',').any(|f| f == "crt-static"))
        || env::var_os("CARGO_FEATURE_STATIC_CRT").is_some();

    let mut config = cmake::Config::new(manifest.join("libjxl"));
    // A debug libjxl takes minutes to encode a page, so it is always built
    // optimized, whatever the Rust profile.
    config
        .profile("Release")
        .define("BUILD_SHARED_LIBS", "OFF")
        .define("BUILD_TESTING", "OFF")
        .define("JPEGXL_ENABLE_TOOLS", "OFF")
        .define("JPEGXL_ENABLE_DEVTOOLS", "OFF")
        .define("JPEGXL_ENABLE_FUZZERS", "OFF")
        .define("JPEGXL_ENABLE_DOXYGEN", "OFF")
        .define("JPEGXL_ENABLE_MANPAGES", "OFF")
        .define("JPEGXL_ENABLE_BENCHMARK", "OFF")
        .define("JPEGXL_ENABLE_EXAMPLES", "OFF")
        .define("JPEGXL_ENABLE_JNI", "OFF")
        .define("JPEGXL_ENABLE_SJPEG", "OFF")
        .define("JPEGXL_ENABLE_OPENEXR", "OFF")
        .define("JPEGXL_ENABLE_VIEWERS", "OFF")
        .define("JPEGXL_ENABLE_PLUGINS", "OFF")
        .define("JPEGXL_ENABLE_TCMALLOC", "OFF")
        .define("JPEGXL_ENABLE_SKCMS", "ON")
        .define("JPEGXL_BUNDLE_LIBPNG", "OFF");
    if target_env == "msvc" {
        // libjxl doesn't support MSVC's compiler; it builds with clang-cl,
        // which the Visual Studio generator can't pick without Visual
        // Studio's own LLVM.
        config
            .generator("Ninja")
            .define("CMAKE_C_COMPILER", "clang-cl")
            .define("CMAKE_CXX_COMPILER", "clang-cl")
            .define(
                "CMAKE_MSVC_RUNTIME_LIBRARY",
                if crt_static {
                    "MultiThreaded"
                } else {
                    "MultiThreadedDLL"
                },
            );
    }
    let dst = config.build();

    println!(
        "cargo:rustc-link-search=native={}",
        dst.join("lib").display()
    );
    for library in LIBRARIES {
        println!("cargo:rustc-link-lib=static={library}");
    }
    if target_os == "macos" || target_os == "ios" {
        println!("cargo:rustc-link-lib=dylib=c++");
    } else if target_env != "msvc" {
        println!("cargo:rustc-link-lib=dylib=stdc++");
    }

    let bindings = bindgen::Builder::default()
        .header(manifest.join("wrapper.h").display().to_string())
        .clang_arg(format!("-I{}", dst.join("include").display()))
        // The export macros of a static build.
        .clang_arg("-DJXL_STATIC_DEFINE")
        .clang_arg("-DJXL_THREADS_STATIC_DEFINE")
        .clang_arg("-DJXL_CMS_STATIC_DEFINE")
        .allowlist_function("Jxl.*")
        .allowlist_type("Jxl.*")
        .allowlist_var("JXL_.*")
        .prepend_enum_name(false)
        .layout_tests(false)
        .parse_callbacks(Box::new(bindgen::CargoCallbacks::new()))
        .generate()
        .expect("bindgen failed");
    bindings
        .write_to_file(out.join("bindings.rs"))
        .expect("couldn't write bindings.rs");
    // The callbacks name the installed headers; a new vendored copy must
    // rebuild too.
    println!("cargo:rerun-if-changed=libjxl");
    println!("cargo:rerun-if-changed=wrapper.h");
    println!("cargo:rerun-if-changed=build.rs");
}
