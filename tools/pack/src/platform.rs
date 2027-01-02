//! The wheel tag. A pure module has no compiled code, so it is `py3-none-any`.
//! A module with a library names the platform that the library was built for,
//! read from the build host. The tag claims only what the build really needs:
//! a manylinux tag with the host's glibc version, never a guessed one.

use std::process::Command;

use crate::target::Target;

/// `py3-none-any` for a pure module, else `py3-none-<platform>` for this host.
/// The library has no Python ABI, so the Python part is always `py3`, never such as `cp315`.
pub fn compatibility_tag(has_library: bool) -> Result<String, String> {
    if has_library {
        Ok(format!("py3-none-{}", host_platform()?))
    } else {
        Ok("py3-none-any".to_string())
    }
}

/// The platform tag of the system that is built for.
pub fn host_platform() -> Result<String, String> {
    let target = Target::read()?;
    // The tag names the C library or system version, which only the system itself tells.
    if target.os != "windows" && !target.is_host() {
        return Err(format!("build for {} on that system: its version goes into the tag", target.os));
    }
    let arch = target.arch.as_str();
    match target.os.as_str() {
        "linux" => {
            linux_libc(&target)?;
            linux_platform(arch, &capture("getconf", &["GNU_LIBC_VERSION"])?)
        }
        "macos" => macos_platform(arch, &capture("sw_vers", &["-productVersion"])?),
        "windows" => windows_platform(arch),
        other => Err(format!(
            "cannot tag a library wheel for {other}: only Linux, macOS and Windows are supported"
        )),
    }
}

/// Only a build against glibc may say `manylinux`.
fn linux_libc(target: &Target) -> Result<(), String> {
    if target.is_musl() {
        return Err("a build for musl gets no wheel: the tag manylinux says that it runs with glibc. \
                    Set CARGO_BUILD_TARGET to a -gnu target"
            .to_string());
    }
    Ok(())
}

/// `getconf GNU_LIBC_VERSION` prints `glibc 2.42`; the tag is `manylinux_2_42_<arch>`.
pub fn linux_platform(arch: &str, getconf_output: &str) -> Result<String, String> {
    let version = getconf_output
        .trim()
        .strip_prefix("glibc ")
        .ok_or_else(|| glibc_error(getconf_output))?;
    let (major, minor) = version
        .split_once('.')
        .ok_or_else(|| glibc_error(getconf_output))?;
    let major: u32 = major.parse().map_err(|_| glibc_error(getconf_output))?;
    let minor: u32 = minor.parse().map_err(|_| glibc_error(getconf_output))?;
    Ok(format!("manylinux_{major}_{minor}_{}", linux_arch(arch)?))
}

fn glibc_error(output: &str) -> String {
    format!(
        "cannot read the glibc version from `getconf GNU_LIBC_VERSION` (got {:?}); \
         build on a glibc system, not musl",
        output.trim()
    )
}

/// `sw_vers -productVersion` prints `14.5`; the tag is `macosx_14_0_<arch>`.
/// The minor digit is always 0, as the macOS wheel tags have always used.
pub fn macos_platform(arch: &str, sw_vers_output: &str) -> Result<String, String> {
    let text = sw_vers_output.trim();
    let major: u32 = text
        .split('.')
        .next()
        .and_then(|m| m.parse().ok())
        .ok_or_else(|| {
            format!("cannot read the macOS version from `sw_vers` (got {text:?}); expected e.g. 14.5")
        })?;
    let arch = match arch {
        "x86_64" => "x86_64",
        "aarch64" => "arm64",
        other => return Err(unknown_arch("macOS", other)),
    };
    Ok(format!("macosx_{major}_0_{arch}"))
}

pub fn windows_platform(arch: &str) -> Result<String, String> {
    match arch {
        "x86_64" => Ok("win_amd64".to_string()),
        "aarch64" => Ok("win_arm64".to_string()),
        other => Err(unknown_arch("Windows", other)),
    }
}

fn linux_arch(arch: &str) -> Result<&'static str, String> {
    match arch {
        "x86_64" => Ok("x86_64"),
        "aarch64" => Ok("aarch64"),
        other => Err(unknown_arch("Linux", other)),
    }
}

fn unknown_arch(os: &str, arch: &str) -> String {
    format!("{os} on {arch} is not a supported build host; build on x86_64 or aarch64")
}

/// Runs a small system tool and returns its standard output.
fn capture(program: &str, args: &[&str]) -> Result<String, String> {
    let output = Command::new(program)
        .args(args)
        .output()
        .map_err(|e| format!("cannot run {program}: {e}"))?;
    if !output.status.success() {
        return Err(format!("{program} failed; the platform tag needs it"));
    }
    String::from_utf8(output.stdout).map_err(|_| format!("{program} printed text that is not UTF-8"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_tag_uses_host_glibc() {
        assert_eq!(linux_platform("x86_64", "glibc 2.42\n").as_deref(), Ok("manylinux_2_42_x86_64"));
        assert_eq!(linux_platform("aarch64", "glibc 2.39").as_deref(), Ok("manylinux_2_39_aarch64"));
    }

    #[test]
    fn linux_without_glibc_is_an_error() {
        assert!(linux_platform("x86_64", "musl 1.2").is_err());
        assert!(linux_platform("x86_64", "").is_err());
        assert!(linux_platform("riscv64", "glibc 2.42").is_err());
    }

    #[test]
    fn macos_tag_uses_major_and_arch() {
        assert_eq!(macos_platform("x86_64", "14.5\n").as_deref(), Ok("macosx_14_0_x86_64"));
        assert_eq!(macos_platform("aarch64", "15.1").as_deref(), Ok("macosx_15_0_arm64"));
        assert!(macos_platform("aarch64", "fourteen").is_err());
    }

    #[test]
    fn windows_tag_per_arch() {
        assert_eq!(windows_platform("x86_64").as_deref(), Ok("win_amd64"));
        assert_eq!(windows_platform("aarch64").as_deref(), Ok("win_arm64"));
        assert!(windows_platform("x86").is_err());
    }

    #[test]
    fn a_musl_build_is_not_named_manylinux() {
        let target = Target::of("x86_64-unknown-linux-musl").expect("linux");
        assert!(linux_libc(&target).expect_err("musl").contains("musl"));
        assert!(linux_libc(&Target::of("x86_64-unknown-linux-gnu").expect("linux")).is_ok());
    }
}
