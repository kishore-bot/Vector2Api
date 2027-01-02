//! The container file of each shape: no root, no secret, the exec form, and
//! `new container` leaves what is there.

use std::fs;
use std::path::PathBuf;

use super::container::{self, Program, Setup, commands};
use super::container_add::new_container;
use super::Shape;
use super::names::Taken;
use super::new::new_app;
use crate::modules::Env;
use crate::{NewApp, Target};

fn folder(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("v2-container-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).expect("a folder for the test");
    path
}

fn file(setup: &Setup, name: &str) -> Option<String> {
    container::files(setup).into_iter().find(|(path, _)| path == name).map(|(_, text)| text)
}

/// The instructions, without the comments.
fn instructions(text: &str) -> String {
    text.lines().filter(|line| !line.starts_with('#')).collect::<Vec<_>>().join("\n")
}

#[test]
fn the_image_is_not_root_and_takes_vector2api_only_from_wheels() {
    let setup = Setup::new_app("shop", false, (3, 15));
    let text = file(&setup, "Containerfile").expect("made");
    let lines = instructions(&text);
    assert!(lines.contains("USER 10001:10001"), "{text}");
    assert!(lines.contains(
        "ENTRYPOINT [\"/opt/venv/bin/vector2\", \"run\", \"--flavor\", \"release\", \"--host\", \"0.0.0.0\"]"
    ));
    assert!(lines.contains("--no-index --find-links wheels -r pyproject.toml"));
    assert!(lines.contains("--no-deps --require-hashes -r requirements.lock"));
    assert!(lines.contains("put the Linux wheels"));
    assert!(lines.contains("EXPOSE 8443/udp 8443/tcp") && lines.contains("HEALTHCHECK"));
    for word in ["@IMAGE@", "@EXPOSE@", "@HEALTH@", "@TARGET@", "@RUN_"] {
        assert!(!text.contains(word), "{word} left in:\n{text}");
    }
    // Every base image is fixed by its digest and named in full.
    for from in lines.lines().filter(|line| line.starts_with("FROM ")) {
        assert!(from.starts_with("FROM docker.io/") && from.contains("@sha256:"), "{from}");
    }
    // Words that only one of the two builders knows.
    for word in ["# syntax", "--mount", "--link", "<<"] {
        assert!(!text.contains(word), "{word}");
    }
    // No secret is copied by name, and no tool of the build is left.
    for word in ["COPY certs", "COPY .env", "curl", "apt-get", "gcc"] {
        assert!(!lines.contains(word), "{word}");
    }
    assert!(file(&setup, "compose.yaml").is_none());
}

#[test]
fn keys_env_files_databases_and_tests_are_held_back() {
    let text = file(&Setup::new_app("shop", false, (3, 15)), ".dockerignore").expect("made");
    let held = instructions(&text);
    let held: Vec<&str> = held.lines().collect();
    for line in [".git", "**/.venv", "**/.vector", "**/*.pem", "**/*.key", "**/.env", "**/*.db", "**/tests", "certs"] {
        assert!(held.contains(&line), "{line}");
    }
    for needed in ["wheels", "secrets.toml", "pyproject.toml"] {
        assert!(!held.iter().any(|line| line.contains(needed)), "{needed}");
    }
}

#[test]
fn without_tcp_there_is_no_tcp_port_and_no_active_health_check() {
    let mut setup = Setup::new_app("shop", false, (3, 15));
    setup.http_tcp = false;
    let text = file(&setup, "Containerfile").expect("made");
    assert!(!instructions(&text).contains("HEALTHCHECK") && !text.contains("8443/tcp"));
}

#[test]
fn each_program_gets_its_two_commands_and_podman_comes_first() {
    assert_eq!(Program::pick(|_| true), Some(Program::Podman));
    assert_eq!(Program::pick(|name| name == "docker"), Some(Program::Docker));
    assert_eq!(Program::pick(|_| false), None);
    let setup = Setup::new_app("shop", false, (3, 15));
    let podman = commands(Some(Program::Podman), &setup);
    assert_eq!(podman[0], "podman build -t shop .");
    assert!(podman[1].starts_with("podman run ") && podman[1].contains("-p 8443:8443/udp"));
    assert!(podman[1].contains("-v ./certs/server.key:/app/certs/server.key:ro"));
    let docker = commands(Some(Program::Docker), &setup);
    assert_eq!(docker[0], "docker build -f Containerfile -t shop .");
    assert!(!docker[1].contains("--userns") && !docker.join(" ").contains("podman"));
    let none = commands(None, &setup);
    assert!(none.len() == 1 && none[0].contains("Podman or Docker"), "{none:?}");
}

#[test]
fn compose_publishes_one_service_and_never_the_key_of_the_authority() {
    let mut setup = Setup::new_app("shop", true, (3, 15));
    setup.services = vec!["billing".into(), "main".into()];
    let text = file(&setup, "compose.yaml").expect("made");
    assert!(text.contains("command: [\"--service\", \"billing\"]"), "{text}");
    assert_eq!(text.matches("\n    ports:\n").count(), 1);
    assert!(text.contains("main.key:/app/.vector/services/release/main.key:ro"));
    assert!(!instructions(&text).contains("ca.key"));
    assert!(text.contains("networks:\n  app: {}"));
}

#[test]
fn new_app_writes_them_unless_it_is_told_not_to() {
    for (shape, no_container) in [(Shape::Modular, false), (Shape::Services, false), (Shape::Modular, true)] {
        let root = folder(&format!("{}-{no_container}", shape.word()));
        let env = Env {
            python: "/no/such/python".into(),
            version: (3, 15),
            folder: root.clone(),
            package: root.join("no-site/vector2"),
        };
        let asked = NewApp { name: "shop".into(), shape, from: None, no_install: true, no_container };
        let made = new_app(&env, &asked, &Taken::default()).expect("made");
        let app = root.join("shop");
        assert_eq!(app.join("Containerfile").is_file(), !no_container);
        assert_eq!(app.join(".dockerignore").is_file(), !no_container);
        assert_eq!(app.join("compose.yaml").is_file(), !no_container && shape == Shape::Services);
        assert_eq!(made.container.is_some(), !no_container);
        let config = fs::read_to_string(app.join("vector.toml")).expect("read");
        // `check` must not read release: `vector.toml` stays as without a container.
        assert!(!config.contains("flavors.release"), "{config}");
        let told = made.left.iter().any(|line| line.contains("[flavors.release.server]"));
        assert_eq!(told, !no_container, "{:?}", made.left);
        let _ = fs::remove_dir_all(&root);
    }
}

#[test]
fn new_container_reads_the_app_and_overwrites_nothing() {
    let root = folder("there");
    let target = Target::parse("main.py:web");
    assert!(new_container(&root, &target, (3, 14)).is_err(), "no app");
    fs::write(root.join("main.py"), "web = App()\n").expect("file");
    fs::write(root.join(".dockerignore"), "mine\n").expect("file");
    fs::write(
        root.join("vector.toml"),
        "[app]\nname = \"My Shop\"\n[server]\nport = 9000\n[flavors.release.server]\ncert = \"/srv/a.pem\"\nkey = \"/srv/a.key\"\n",
    )
    .expect("file");
    fs::write(root.join("secrets.toml"), "[release]\n\"a.b\" = \"x\"\n").expect("file");
    let added = new_container(&root, &target, (3, 14)).expect("made");
    assert_eq!(added.files, ["Containerfile"]);
    assert_eq!(fs::read_to_string(root.join(".dockerignore")).expect("read"), "mine\n");
    assert!(added.left.iter().any(|line| line.contains(".dockerignore")), "{:?}", added.left);
    // The name of the app is no image name, so the folder gives it.
    assert!(added.setup.image.starts_with("v2-container-there-"), "{}", added.setup.image);
    assert_eq!((added.setup.port, added.setup.http_tcp, added.setup.sealed), (9000, false, true));
    let text = fs::read_to_string(root.join("Containerfile")).expect("read");
    assert!(text.contains("\"0.0.0.0\", \"main.py:web\"]"), "{text}");
    assert!(text.contains("./certs/server.key:/srv/a.key:ro"), "{text}");
    assert!(text.contains("./.vector/keys/release.key:/run/secrets/vector.key:ro"));
    // A second time changes nothing.
    assert!(new_container(&root, &target, (3, 14)).expect("ok").files.is_empty());
    fs::remove_file(root.join("Containerfile")).expect("removed");
    fs::write(root.join("vector.toml"), "[server]\ncert = \"a b\"\n").expect("file");
    assert!(new_container(&root, &target, (3, 14)).is_err());
    assert!(!root.join("Containerfile").exists());
    let _ = fs::remove_dir_all(&root);
}
