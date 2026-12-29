//! Windows: librdkafka uses the login functions of the system, and nobody else
//! names their library.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let is = |name: &str, wanted: &str| std::env::var(name).is_ok_and(|found| found == wanted);
    if is("CARGO_CFG_TARGET_OS", "windows") {
        // The linker of GNU reads libraries in their order, so this one comes last.
        let gnu = is("CARGO_CFG_TARGET_ENV", "gnu");
        println!("cargo:rustc-link-arg={}", if gnu { "-lsecur32" } else { "secur32.lib" });
    }
}
