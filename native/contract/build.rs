fn main() {
    for input in [
        "../include/vector2.h",
        "../include/vector2.hpp",
        "../examples/hello_c/hello.c",
        "../examples/hello_cpp/hello.cpp",
        "src/contract.c",
        "src/exception.cpp",
    ] {
        println!("cargo:rerun-if-changed={input}");
    }
    cc::Build::new()
        .std("c17")
        .include("../include")
        .define("v2_module", "fixture_c_entry")
        .files(["src/contract.c", "../examples/hello_c/hello.c"])
        .compile("v2_contract_c");
    cc::Build::new()
        .cpp(true)
        .std("c++23")
        .include("../include")
        .define("v2_module", "fixture_cpp_entry")
        .files(["src/exception.cpp", "../examples/hello_cpp/hello.cpp"])
        .compile("v2_contract_cpp");
}
