use std::path::Path;

fn main() {
    // Read when the script runs: a cached script may come from another copy of the repository.
    let manifest = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets it");
    let native = Path::new(&manifest).join("../../native");
    let include = native.join("include");
    println!("cargo:rerun-if-changed={}", native.display());

    cc::Build::new()
        .file(native.join("kernels/size.c"))
        .include(&include)
        .std("c11")
        .warnings(true)
        .warnings_into_errors(true)
        .compile("v2_c");

    cc::Build::new()
        .cpp(true)
        .file(native.join("kernels/json_scan.cpp"))
        .include(&include)
        .std("c++20")
        .warnings(true)
        .warnings_into_errors(true)
        .compile("v2_cpp");
}
