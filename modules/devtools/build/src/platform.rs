//! The kinds of servers that a package can be made for.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Linux,
    Windows,
}

pub const NAMES: &str = "linux-x86_64 or windows-x86_64";

impl Platform {
    /// The kind of this computer, when packages can be made for it.
    pub fn here() -> Option<Self> {
        match (std::env::consts::OS, std::env::consts::ARCH) {
            ("linux", "x86_64") => Some(Self::Linux),
            ("windows", "x86_64") => Some(Self::Windows),
            _ => None,
        }
    }

    /// # Errors
    /// There are no wheels of the engine for it, or the name is wrong.
    pub fn parse(name: &str) -> Result<Self, String> {
        match name {
            "linux-x86_64" => Ok(Self::Linux),
            "windows-x86_64" => Ok(Self::Windows),
            _ if ["linux-aarch64", "linux-arm64", "windows-arm64"].contains(&name) || name.starts_with("macos") || name.starts_with("darwin") => {
                Err(format!("there are no wheels of vector2api for {name} yet. Use {NAMES}"))
            }
            _ => Err(format!("unknown platform {name:?}. Use {NAMES}")),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Linux => "linux-x86_64",
            Self::Windows => "windows-x86_64",
        }
    }

    /// What uv calls its Python.
    pub fn python_key(self, version: &str) -> String {
        match self {
            Self::Linux => format!("cpython-{version}-linux-x86_64-gnu"),
            Self::Windows => format!("cpython-{version}-windows-x86_64-none"),
        }
    }

    /// What uv calls the computer that a wheel is for. glibc 2.28, as our own wheels.
    pub fn wheels(self) -> &'static str {
        match self {
            Self::Linux => "x86_64-manylinux_2_28",
            Self::Windows => "x86_64-pc-windows-msvc",
        }
    }

    /// The end of the package's name.
    pub fn ending(self) -> &'static str {
        match self {
            Self::Linux => ".tar.gz",
            Self::Windows => ".zip",
        }
    }

    /// The interpreter, in the package.
    pub fn python(self) -> &'static str {
        match self {
            Self::Linux => "python/bin/python3",
            Self::Windows => "python/python.exe",
        }
    }

    /// The folder of the interpreter: programs of modules look beside it.
    pub fn programs(self) -> &'static str {
        match self {
            Self::Linux => "python/bin",
            Self::Windows => "python",
        }
    }

    /// The standard library. `short` is `3.15`.
    pub fn library(self, short: &str) -> String {
        match self {
            Self::Linux => format!("python/lib/python{short}"),
            Self::Windows => "python/Lib".to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Platform;

    #[test]
    fn a_kind_without_wheels_is_said_so() {
        assert_eq!(Platform::parse("linux-x86_64"), Ok(Platform::Linux));
        for name in ["linux-aarch64", "macos-arm64"] {
            assert!(Platform::parse(name).unwrap_err().contains("no wheels"), "{name}");
        }
        assert!(Platform::parse("../x").unwrap_err().contains("unknown platform"));
    }
}
