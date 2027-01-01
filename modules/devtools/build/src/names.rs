//! Which files of the app never go into a package, and which the server does not
//! need. By name here; [`secret_inside`] looks at what is in a file.

/// Folders that belong to this computer, wherever they are.
const OWN_FOLDERS: [&str; 13] = [
    ".git", ".hg", ".svn", ".venv", ".vector", "__pycache__", ".pytest_cache", ".mypy_cache", ".ruff_cache", ".tox", ".nox",
    "node_modules", ".ipynb_checkpoints",
];
/// Folders at the top with things for the build or with keys.
const TOP_FOLDERS: [&str; 2] = ["wheels", "certs"];
/// Tools of the developer.
const TOOL_FOLDERS: [&str; 9] = [".github", ".gitlab", ".vscode", ".idea", ".claude", ".codex", ".cursor", ".agents", ".devcontainer"];
const TOOL_FILES: [&str; 14] = [
    ".gitignore", ".gitattributes", ".gitmodules", ".dockerignore", ".editorconfig", ".pre-commit-config.yaml", "containerfile", "dockerfile",
    "compose.yaml", "docker-compose.yml", "agents.md", "claude.md", "requirements.in", "vector.format.toml",
];
const KEY_ENDS: [&str; 9] = [".pem", ".key", ".p12", ".pfx", ".jks", ".keystore", ".ppk", ".retired", ".env"];
const KEY_FILES: [&str; 11] = [
    ".env", "id_rsa", "id_dsa", "id_ecdsa", "id_ed25519", ".netrc", "_netrc", ".pypirc", ".npmrc", ".git-credentials", ".pgpass",
];
const DATA_ENDS: [&str; 4] = [".db", ".sqlite", ".sqlite3", ".db3"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Why {
    /// A key, a password file or a database: never, in no flavor.
    Secret,
    /// Of this computer: environments, caches, packages made before.
    Own,
    /// Tests, type files and tools: not in release and uat.
    Spare,
}

/// Why the folder `rel` (with `/`, from the app) stays out.
pub fn folder(rel: &str, trim: bool) -> Option<Why> {
    let low = rel.to_lowercase();
    let name = low.rsplit('/').next().unwrap_or(&low);
    match name {
        _ if OWN_FOLDERS.contains(&name) || package(name) => Some(Why::Own),
        "certs" if TOP_FOLDERS.contains(&low.as_str()) => Some(Why::Secret),
        _ if TOP_FOLDERS.contains(&low.as_str()) => Some(Why::Own),
        _ if trim && (name == "tests" || TOOL_FOLDERS.contains(&name)) => Some(Why::Spare),
        _ => None,
    }
}

/// Why the file `rel` stays out.
pub fn file(rel: &str, trim: bool) -> Option<Why> {
    let low = rel.to_lowercase();
    let name = low.rsplit('/').next().unwrap_or(&low);
    let data = DATA_ENDS.iter().any(|end| name.ends_with(end) || name.contains(&format!("{end}-")));
    if data || KEY_FILES.contains(&name) || name.starts_with(".env.") || KEY_ENDS.iter().any(|end| name.ends_with(end)) {
        return Some(Why::Secret);
    }
    if name.ends_with(".pyc") || package(name) || name == ".ds_store" || name == "thumbs.db" {
        return Some(Why::Own);
    }
    let test = name == "conftest.py" || name.ends_with("_test.py") || name.starts_with("test_") && name.ends_with(".py");
    (trim && (test || name.ends_with(".pyi") || TOOL_FILES.contains(&name))).then_some(Why::Spare)
}

/// A package made before, or the folder that one was unpacked to.
fn package(name: &str) -> bool {
    let name = name.trim_start_matches('.').trim_end_matches(".part");
    let name = name.strip_suffix(".tar.gz").or_else(|| name.strip_suffix(".zip")).unwrap_or(name);
    ["linux-x86_64", "windows-x86_64"].iter().any(|platform| {
        let head = name.strip_suffix(platform).and_then(|head| head.strip_suffix('-'));
        head.is_some_and(|head| v2_config::FLAVORS.iter().any(|flavor| head.ends_with(&format!("-{flavor}"))))
    })
}

/// Whether the text holds a private key: its first line and then the key itself.
/// A file that only speaks of one, or shows `...`, has none.
pub fn secret_inside(bytes: &[u8]) -> bool {
    after(bytes, b"PRIVATE KEY-----").any(key_follows) || after(bytes, b"vector-key-1:").any(key_follows)
}

/// What stands behind each `mark`.
fn after<'a>(bytes: &'a [u8], mark: &'a [u8]) -> impl Iterator<Item = &'a [u8]> {
    let found = bytes.windows(mark.len()).enumerate().filter(move |(_, part)| *part == mark);
    found.map(move |(at, _)| &bytes[at + mark.len()..])
}

/// 32 letters of base64, on the next lines or written as `\n` in a text. The head
/// lines of an old encrypted key (`Proc-Type: 4`) count as a key too.
fn key_follows(rest: &[u8]) -> bool {
    let mut rest = rest;
    while let [b'\r' | b'\n' | b' ' | b'\t' | b'"' | b'\'' | b'+', tail @ ..] | [b'\\', b'n' | b'r', tail @ ..] = rest {
        rest = tail;
    }
    let base64 = |byte: &&u8| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'=');
    rest.starts_with(b"Proc-Type:") || rest.iter().take_while(base64).count() >= 32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_databases_and_env_files_never_go_in() {
        for name in [".env", ".ENV", "deep/.env.local", "prod.env", "a/server.PEM", "x.key", "id_rsa", "shop.db", "shop.db-wal", "a.sqlite3", ".npmrc", "release.retired"] {
            assert_eq!(file(name, false), Some(Why::Secret), "{name}");
        }
        assert_eq!(folder(".vector", false), Some(Why::Own));
        assert_eq!(folder("certs", false), Some(Why::Secret));
        for name in ["secrets.toml", "vector.toml", "app.py", "keys.py", "environment.py", "migrations/0001_first.json", "web/certs.html"] {
            assert_eq!(file(name, true), None, "{name}");
        }
    }

    #[test]
    fn tests_and_type_files_stay_out_of_release_only() {
        for name in ["tests/a.py", "features/x/test_x.py", "x_test.py", "conftest.py", "a.pyi", "Containerfile"] {
            let out = |trim| file(name, trim).or_else(|| folder(name.split('/').next().unwrap(), trim));
            assert_eq!((out(true), out(false)), (Some(Why::Spare), None), "{name}");
        }
        assert_eq!(file("latest_news.py", true), None);
    }

    #[test]
    fn a_package_of_before_is_known_by_its_name() {
        for name in ["shop-1.4.0-release-linux-x86_64.tar.gz", "shop-1-dev-windows-x86_64.zip", ".shop-1-dev-windows-x86_64.zip.part"] {
            assert_eq!(file(name, false), Some(Why::Own), "{name}");
        }
        assert_eq!(folder("dist/shop-1.4.0-release-linux-x86_64", false), Some(Why::Own));
        assert_eq!(folder("dist", false), None, "a folder of web files may have that name");
    }

    #[test]
    fn a_key_is_found_by_what_is_in_the_file() {
        let key = "MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSj";
        for text in [
            format!("-----BEGIN PRIVATE KEY-----\n{key}\n"),
            format!("x = \"-----BEGIN RSA PRIVATE KEY-----\\n{key}\""),
            format!("-----BEGIN PRIVATE KEY-----\" \\n \"{key}\"").replace(" \\n", ""),
            "-----BEGIN RSA PRIVATE KEY-----\r\nProc-Type: 4,ENCRYPTED\r\n".to_owned(),
            format!("vector-key-1:{key}=\n"),
        ] {
            assert!(secret_inside(text.as_bytes()), "{text}");
        }
        for text in ["-----BEGIN PRIVATE KEY-----\n...\n", "if \"PRIVATE KEY-----\" in text: refuse()", "-----BEGIN CERTIFICATE-----\nMIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSj"] {
            assert!(!secret_inside(text.as_bytes()), "{text}");
        }
    }
}
