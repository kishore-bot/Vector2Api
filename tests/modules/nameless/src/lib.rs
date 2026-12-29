//! Fixture `nameless`: a library with no `v2_module` symbol. The engine must say
//! that the file is not a module, and name the symbol it looked for.

/// Public, but not exported under the module symbol.
pub fn not_a_module() -> u32 {
    0
}
