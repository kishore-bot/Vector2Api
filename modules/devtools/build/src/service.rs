//! `NAME.service`: the app as a service of systemd, which gives it its files and
//! takes every other right away.

use sha2::{Digest, Sha256};

use crate::archive::hex;
use crate::settings::Settings;

const LOCKED: &str = "\
ProtectKernelTunables=yes
ProtectKernelLogs=yes
ProtectProc=invisible
RestrictNamespaces=yes
SystemCallArchitectures=native
SystemCallFilter=@system-service
SystemCallErrorNumber=EPERM
";

/// The module sandbox makes an own small system (namespaces and mounts) for each run.
const WITH_SANDBOX: &str = "\
# Looser than it could be: the module sandbox is in use. It locks foreign code into
# namespaces of its own, and for that the service must be allowed to make them.
# Without the module, vector2 build also writes RestrictNamespaces, SystemCallFilter,
# ProtectKernelTunables, ProtectKernelLogs and ProtectProc.
SystemCallArchitectures=native
";

/// The names of the files that systemd hands over, such as `server.key`.
pub fn credentials(settings: &Settings, name: &str) -> Vec<String> {
    let given = format!("/run/credentials/{name}.service/");
    let own = [&settings.cert, &settings.key].into_iter().flatten().filter_map(|path| path.strip_prefix(&given));
    let mut found: Vec<String> = own.filter(|file| !file.contains('/')).map(str::to_owned).collect();
    if settings.sealed {
        found.push("vector.key".into());
    }
    found
}

/// The name of the user: never the plain name of the app, because systemd takes a user
/// that is there already, and an app may be called `postgres` or `root`. At most 31
/// characters.
pub fn user(name: &str) -> String {
    match name.len() <= 28 {
        true => format!("v2-{name}"),
        false => format!("v2-{}", &hex(&Sha256::digest(name.as_bytes()))[..12]),
    }
}

/// The folders of the app that it writes to, with their names in `/var/lib/NAME`. The
/// package has them empty, because nothing can be put over a folder that is not there.
pub fn own_folders(settings: &Settings) -> Vec<(&'static str, String)> {
    let mut found = vec![("vector", ".vector".to_owned())];
    let files = settings.files.as_deref().map(|path| path.trim_start_matches("./").trim_end_matches('/'));
    if let Some(path) = files.filter(|path| *path != ".vector" && !path.starts_with(".vector/")) {
        found.push(("files", path.to_owned()));
    }
    found
}

/// The words that start the app, behind the path of Python.
pub fn words(flavor: &str) -> String {
    format!("-I -B -u -m vector2 run --flavor {flavor}")
}

pub fn text(settings: &Settings, name: &str, version: &str, flavor: &str) -> String {
    let mut given = String::new();
    for file in credentials(settings, name) {
        given.push_str(&format!("LoadCredential={file}:/etc/{name}/{file}\n"));
        if file == "vector.key" {
            given.push_str("Environment=VECTOR_KEY_FILE=%d/vector.key\n");
        }
    }
    let (mut folders, mut binds) = (String::new(), String::new());
    for (own, path) in own_folders(settings) {
        folders.push_str(&format!(" {name}/{own}"));
        binds.push_str(&format!("BindPaths=/var/lib/{name}/{own}:/opt/{name}/current/app/{path}\n"));
    }
    let data = format!("# What modules write into the folder of the app stays there too, for every version.\nStateDirectory={name}{folders}\n{binds}");
    let rights = match settings.port {
        // A port below 1024 needs this one right.
        1..1024 => "AmbientCapabilities=CAP_NET_BIND_SERVICE\nCapabilityBoundingSet=CAP_NET_BIND_SERVICE\n",
        _ => "CapabilityBoundingSet=\n",
    };
    let locked = if settings.modules.iter().any(|module| module == "sandbox") { WITH_SANDBOX } else { LOCKED };
    format!(
        "\
# {name} {version} ({flavor}), made by vector2 build. Change a copy with: systemctl edit {name}
[Unit]
Description={name}
Wants=network-online.target
After=network-online.target

[Service]
WorkingDirectory=/opt/{name}/current/app
ExecStart=/opt/{name}/current/python/bin/python3 {} --host 0.0.0.0
Restart=on-failure
RestartSec=2
# The engine ends running requests first ([limits] drain).
KillMode=mixed
TimeoutStopSec={}
# A user for this app only, made once (START.txt). Its data is in /var/lib/{name}. Not
# DynamicUser: systemd then opens the data only in /var/lib, not in the folder of the app.
User={}
RemoveIPC=yes
StateDirectoryMode=0700
{data}{given}{rights}NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes
PrivateDevices=yes
ProtectControlGroups=yes
ProtectKernelModules=yes
ProtectClock=yes
ProtectHostname=yes
RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX AF_NETLINK
RestrictRealtime=yes
RestrictSUIDSGID=yes
LockPersonality=yes
UMask=0077
{locked}
[Install]
WantedBy=multi-user.target
",
        words(flavor),
        settings.drain + 20,
        user(name),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(toml: &str) -> Settings {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("vector.toml"), toml).unwrap();
        Settings::read(folder.path(), "release").unwrap()
    }

    #[test]
    fn keys_come_from_systemd_and_a_low_port_gets_its_right() {
        let toml = "[server]\nport = 443\ncert = \"/run/credentials/shop.service/server.pem\"\nkey = \"/run/credentials/shop.service/server.key\"\n";
        let mut settings = settings(toml);
        settings.sealed = true;
        let text = text(&settings, "shop", "1", "release");
        for line in [
            "LoadCredential=server.key:/etc/shop/server.key", "LoadCredential=vector.key:/etc/shop/vector.key", "Environment=VECTOR_KEY_FILE=%d/vector.key",
            "CapabilityBoundingSet=CAP_NET_BIND_SERVICE", "RestrictNamespaces=yes", "TimeoutStopSec=30", "ProtectSystem=strict",
            "StateDirectoryMode=0700", "UMask=0077",
        ] {
            assert!(text.lines().any(|one| one == line), "{line}\n{text}");
        }
    }

    #[test]
    fn a_folder_that_the_app_writes_to_is_kept_for_every_version() {
        let of = |path: &str| {
            let settings = settings(&format!("[modules]\nuse = [\"local\"]\n[storage]\nkind = \"local\"\n{path}"));
            own_folders(&settings).into_iter().map(|(_, path)| path).collect::<Vec<_>>()
        };
        assert_eq!((of(""), of("path = \"./data/up/\"\n")), (vec![".vector".to_owned()], vec![".vector".to_owned(), "data/up".to_owned()]));
        assert!(text(&settings(""), "shop", "1", "uat").contains("\nStateDirectory=shop shop/vector\nBindPaths=/var/lib/shop/vector:/opt/shop/current/app/.vector\n"));
    }

    #[test]
    fn the_user_has_a_name_that_systemd_takes() {
        assert_eq!((user("shop"), user("3d-shop")), ("v2-shop".to_owned(), "v2-3d-shop".to_owned()));
        assert_eq!((user(&"a".repeat(28)).len(), user(&"a".repeat(29)).len()), (31, 15));
    }

    #[test]
    fn an_app_never_runs_as_a_user_that_is_there_already() {
        for name in ["root", "postgres", "www-data"] {
            let text = text(&settings(""), name, "1", "release");
            assert!(text.contains(&format!("\nUser=v2-{name}\n")), "{text}");
        }
    }

    #[test]
    fn sandbox_makes_it_looser_and_it_says_why() {
        let text = text(&settings("[modules]\nuse = [\"sandbox\"]\n[server]\nkey = \"/etc/x.key\"\n"), "shop", "1", "release");
        assert!(!text.contains("\nRestrictNamespaces=") && !text.contains("\nSystemCallFilter=") && text.contains("module sandbox is in use"));
        assert!(text.contains("\nCapabilityBoundingSet=\n") && !text.contains("LoadCredential"));
    }
}
