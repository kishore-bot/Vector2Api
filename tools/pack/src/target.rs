//! For which system the wheel is: this one, or the one that `CARGO_BUILD_TARGET`
//! names, which cargo reads too.

use std::path::{Path, PathBuf};

/// A system and a processor, in the words of `std::env::consts`.
#[derive(Debug, PartialEq, Eq)]
pub struct Target {
    pub os: String,
    pub arch: String,
    /// The folder that cargo adds for a named target.
    folder: Option<String>,
}

impl Target {
    /// # Errors
    /// `CARGO_BUILD_TARGET` names a system that is not Linux, macOS or Windows.
    pub fn read() -> Result<Self, String> {
        match std::env::var("CARGO_BUILD_TARGET") {
            Ok(triple) if !triple.is_empty() => Self::of(&triple),
            _ => Ok(Self { os: std::env::consts::OS.into(), arch: std::env::consts::ARCH.into(), folder: None }),
        }
    }

    pub(crate) fn of(triple: &str) -> Result<Self, String> {
        let os = [("windows", "windows"), ("linux", "linux"), ("darwin", "macos")]
            .into_iter()
            .find_map(|(part, os)| triple.split('-').any(|one| one == part).then_some(os))
            .ok_or_else(|| format!("CARGO_BUILD_TARGET = {triple} is not Linux, macOS or Windows"))?;
        let arch = triple.split('-').next().unwrap_or(triple);
        Ok(Self { os: os.into(), arch: arch.into(), folder: Some(triple.into()) })
    }

    /// Whether this computer runs what is built.
    pub fn is_host(&self) -> bool {
        self.os == std::env::consts::OS && self.arch == std::env::consts::ARCH
    }

    /// Whether the C compiler is the one of Visual Studio.
    pub fn is_msvc(&self) -> bool {
        self.folder.as_ref().map_or(cfg!(target_env = "msvc"), |triple| triple.ends_with("-msvc"))
    }

    /// Whether the C library is musl.
    pub fn is_musl(&self) -> bool {
        self.folder.as_ref().map_or(cfg!(target_env = "musl"), |triple| triple.contains("musl"))
    }

    /// The end of the name of a program.
    pub fn exe(&self) -> &'static str {
        if self.os == "windows" { ".exe" } else { "" }
    }

    /// The folder of the `dist` profile below the target folder of cargo.
    pub fn dist(&self, target_dir: &Path) -> PathBuf {
        self.folder.as_ref().map_or_else(|| target_dir.to_owned(), |triple| target_dir.join(triple)).join("dist")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_named_target_gives_its_system_and_folder() {
        let found = Target::of("x86_64-pc-windows-gnu").unwrap();
        assert_eq!((found.os.as_str(), found.arch.as_str(), found.exe()), ("windows", "x86_64", ".exe"));
        assert_eq!(found.dist(Path::new("t")), Path::new("t").join("x86_64-pc-windows-gnu").join("dist"));
        assert!(!found.is_msvc() && Target::of("x86_64-pc-windows-msvc").unwrap().is_msvc());
        assert_eq!(Target::of("aarch64-apple-darwin").unwrap().os, "macos");
        assert!(Target::of("wasm32-unknown-unknown").is_err());
    }
}
