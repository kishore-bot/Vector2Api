//! The small texts of the package: `bin/NAME` and `START.txt`.

use crate::platform::Platform;
use crate::service;
use crate::settings::Settings;

/// `bin/NAME` for Linux. Only what the shell itself has: it runs with an empty PATH.
/// A name from `readlink` is asked only when the script is called through a link.
pub fn shell(name: &str, version: &str, flavor: &str) -> String {
    let cache = if flavor == "dev" { "" } else { " -B" };
    format!(
        "\
#!/bin/sh
# {name} {version} ({flavor}). `run` and `check` take this flavor; every other word goes to vector2.
self=$0
case $self in */*) ;; *) self=./$self ;; esac
if [ -L \"$self\" ]; then self=$(PATH=/usr/bin:/bin readlink -f \"$self\") || exit 1; fi
cd -P \"${{self%/*}}/../app\" || exit 1
root=${{PWD%/app}}
case ${{1-}} in
  run | check) word=$1; shift; set -- \"$word\" --flavor {flavor} \"$@\" ;;
esac
exec \"$root/python/bin/python3\" -I{cache} -u -m vector2 \"$@\"
"
    )
}

/// `bin\NAME.cmd` for Windows.
pub fn batch(name: &str, version: &str, flavor: &str) -> String {
    let cache = if flavor == "dev" { "" } else { " -B" };
    let text = format!(
        "\
@echo off
rem {name} {version} ({flavor}). run and check take this flavor; every other word goes to vector2.
setlocal DisableDelayedExpansion
cd /d \"%~dp0..\\app\" || exit /b 1
set python=\"%~dp0..\\python\\python.exe\" -I{cache} -u -m vector2
if \"%~1\"==\"run\" goto flavor
if \"%~1\"==\"check\" goto flavor
%python% %*
exit /b %errorlevel%
:flavor
set word=%~1
set more=
:next
shift
if \"%~1\"==\"\" goto start
set more=%more% %1
goto next
:start
%python% %word% --flavor {flavor}%more%
exit /b %errorlevel%
"
    );
    text.replace('\n', "\r\n")
}

/// `vector2` beside Python, for a program of a module that looks for it there.
pub const BESIDE: &str = "#!/bin/sh\nexec \"${0%/*}/python3\" -I -B -m vector2 \"$@\"\n";

pub fn start(settings: &Settings, name: &str, version: &str, flavor: &str, platform: Platform, file: &str, needs: Option<&str>) -> String {
    let mut text = format!("{name} {version}, flavor {flavor}, for {}. Made by vector2 build.\n", platform.name());
    if let Some(needs) = needs {
        text.push_str(&format!("The server needs {needs}.\n"));
    }
    if flavor == "dev" {
        let run = if platform == Platform::Linux { format!("bin/{name} run") } else { format!("bin\\{name}.cmd run") };
        text.push_str(&format!("\nFor a computer of your team, NOT for a public server.\n\n  {run}\n\nThe secrets of dev need their key: .vector/keys/dev.key in app, or its path in VECTOR_KEY_FILE.\n"));
        return text;
    }
    text.push_str("\nFirst compare the SHA-256 of the file with the one that the build said. Do not edit files in app: build again.\n");
    if platform == Platform::Windows {
        let key = if settings.sealed { format!("  set VECTOR_KEY_FILE=C:\\ProgramData\\{name}\\vector.key\n") } else { String::new() };
        text.push_str(&format!(
            "\nFIRST TIME AND EACH NEXT VERSION\n  Expand-Archive {file} C:\\{name}\n{key}  C:\\{name}\\{name}-{version}\\bin\\{name}.cmd check\n  \
             C:\\{name}\\{name}-{version}\\bin\\{name}.cmd run --host 0.0.0.0\n\nGOING BACK\n  Start the folder of the version before.\n"
        ));
        return text;
    }
    let keys = service::credentials(settings, name);
    let mut first = String::new();
    if !keys.is_empty() {
        first.push_str(&format!("  sudo install -d -m 700 /etc/{name}     # put here, for root only: {}\n", keys.join(", ")));
    }
    // The data belongs to the user of the service. `check` loads the code of the app, so
    // it has that user too and never root.
    let unit = format!("{name}-once");
    let mut rights = format!("--collect --unit={unit} -p User={} -p NoNewPrivileges=yes -p UMask=0077 -p StateDirectory={name} -p StateDirectoryMode=0700", service::user(name));
    if settings.sealed {
        rights.push_str(&format!(" -p LoadCredential=vector.key:/etc/{name}/vector.key -p Environment=VECTOR_KEY_FILE=/run/credentials/{unit}.service/vector.key"));
    }
    text.push_str(&format!(
        "
FIRST TIME
  sudo useradd --system --user-group --no-create-home --home-dir / --shell /usr/sbin/nologin {}
{first}  sudo mkdir -p /opt/{name} && sudo tar -xzf {file} -C /opt/{name}
  sudo systemd-run --pipe --wait {rights} /opt/{name}/{name}-{version}/bin/{name} check
  The tables of the database, if the app has one. This is a step of its own for each version that changes them:
  sudo systemd-run --pipe --wait {rights} /opt/{name}/{name}-{version}/bin/{name} migrate --flavor {flavor}
  sudo ln -sfn {name}-{version} /opt/{name}/current
  sudo cp /opt/{name}/current/{name}.service /etc/systemd/system/
  sudo systemctl daemon-reload && sudo systemctl enable --now {name}

EACH NEXT VERSION
  The same without the user and the folder in /etc, and at the end: sudo systemctl daemon-reload && sudo systemctl restart {name}

GOING BACK
  sudo ln -sfn {name}-OLD /opt/{name}/current && sudo systemctl restart {name}
  This does not take back a change of the database.

LOGS: journalctl -u {name}      DATA: /var/lib/{name}      BY HAND: bin/{name} run
",
        service::user(name)
    ));
    text
}

#[cfg(all(test, unix))]
mod tests {
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::process::Command;

    /// A package in a folder with a space, with a Python that only says its words.
    fn package() -> tempfile::TempDir {
        let folder = tempfile::tempdir().unwrap();
        let at = folder.path().join("a shop");
        for (name, text) in [
            ("bin/shop", super::shell("shop", "1", "release")),
            ("python/bin/python3", "#!/bin/sh\nprintf '%s|' \"$PWD\" \"$@\"\n".into()),
            ("app/app.py", String::new()),
        ] {
            fs::create_dir_all(at.join(name).parent().unwrap()).unwrap();
            fs::write(at.join(name), text).unwrap();
            fs::set_permissions(at.join(name), fs::Permissions::from_mode(0o755)).unwrap();
        }
        symlink("a shop/bin/shop", folder.path().join("link")).unwrap();
        folder
    }

    #[test]
    fn no_code_of_the_app_runs_as_root() {
        let folder = tempfile::tempdir().unwrap();
        let mut settings = crate::settings::Settings::read(folder.path(), "release").unwrap();
        settings.sealed = true;
        let text = super::start(&settings, "shop", "1", "release", crate::platform::Platform::Linux, "f", None);
        let started: Vec<_> = text.lines().filter(|line| line.contains("bin/shop ") && line.contains("sudo")).collect();
        assert!(started.len() == 2 && started.iter().all(|line| line.contains(" -p User=v2-shop -p NoNewPrivileges=yes ")), "{text}");
    }

    #[test]
    fn the_script_needs_no_path_and_gives_every_word_on() {
        let folder = package();
        let run = |program: &str, words: &[&str], from: &str| {
            let done = Command::new("/bin/sh").arg(program).args(words).env_clear().env("PATH", "").current_dir(folder.path().join(from)).output().unwrap();
            assert!(done.stderr.is_empty(), "{}", String::from_utf8_lossy(&done.stderr));
            String::from_utf8(done.stdout).unwrap()
        };
        let app = folder.path().canonicalize().unwrap().join("a shop/app").display().to_string();
        let head = format!("{app}|-I|-B|-u|-m|vector2|");
        assert_eq!(run("a shop/bin/shop", &["run", "--port", "1 2"], "."), format!("{head}run|--flavor|release|--port|1 2|"));
        assert_eq!(run("shop", &["migrate", "$(x)", "*"], "a shop/bin"), format!("{head}migrate|$(x)|*|"));
        assert_eq!(run("./link", &["check"], "."), format!("{head}check|--flavor|release|"));
    }
}
