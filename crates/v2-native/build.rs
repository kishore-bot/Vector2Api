use std::path::Path;

fn main() {
    let native = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../native");
    let include = native.join("include");
    println!("cargo:rerun-if-changed={}", native.display());

    cc::Build::new()
        .file(native.join("kernels/size.c"))
        .include(&include)
        .std("c2x")
        .warnings(true)
        .warnings_into_errors(true)
        .compile("v2_c");

    cc::Build::new()
        .cpp(true)
        .file(native.join("kernels/json_scan.cpp"))
        .include(&include)
        .std("c++26")
        .warnings(true)
        .warnings_into_errors(true)
        .compile("v2_cpp");
}
