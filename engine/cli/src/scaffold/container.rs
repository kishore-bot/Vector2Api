//! The container file of an app: `Containerfile`, `.dockerignore` and, for a
//! split app, `compose.yaml`. The same files work with Podman and with Docker.
//! The texts are built from a `Setup`, which `new` knows and `new container`
//! (`container_add.rs`) reads from the app.

use std::fmt::Write;
use std::process::Command;

use crate::pythons;

const CONTAINERFILE: &str = include_str!("container/Containerfile.in");
const DOCKERIGNORE: &str = include_str!("container/dockerignore.in");

/// What is left to do when `release` has no certificate. Neither `new` nor
/// `new container` writes it: a `[flavors.release]` section makes `check` read
/// all of release, and a secret stored for dev alone would then be an error.
pub(super) const NO_CERTIFICATE: &str = "release has no certificate, so the container does not \
start. Put yours in certs/ and add to vector.toml:\n\
[flavors.release.server]\n\
cert = \"certs/server.pem\"\n\
key = \"certs/server.key\"";

/// What the files must know about the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Setup {
    /// The name of the image.
    pub image: String,
    /// The services of a split app; empty: no `compose.yaml`.
    pub services: Vec<String>,
    pub port: u16,
    pub http_tcp: bool,
    /// As `vector.toml` says them for release.
    pub cert: String,
    pub key: String,
    /// `[remote] certs`, else the folder of `vector2 secrets services`.
    pub service_certs: String,
    /// `secrets.toml` has values of release, so their key is mounted.
    pub sealed: bool,
    /// The app, when it is not `app.py`.
    pub target: Option<String>,
    /// The Python of the app, which is that of the container.
    pub python: (u8, u8),
}

impl Setup {
    /// A new app, as `templates.rs` writes it.
    pub(super) fn new_app(name: &str, services: bool, python: (u8, u8)) -> Self {
        Self {
            image: name.to_owned(),
            services: if services { vec!["main".into()] } else { Vec::new() },
            port: 8443,
            http_tcp: true,
            cert: "certs/server.pem".into(),
            key: "certs/server.key".into(),
            service_certs: ".vector/services/release".into(),
            sealed: false,
            target: None,
            python,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Program {
    Podman,
    Docker,
}

impl Program {
    /// Podman first. `has` says whether a program answers.
    pub(super) fn pick(has: impl Fn(&str) -> bool) -> Option<Self> {
        if has("podman") {
            Some(Self::Podman)
        } else {
            has("docker").then_some(Self::Docker)
        }
    }

    fn build(self, image: &str) -> String {
        match self {
            Self::Podman => format!("podman build -t {image} ."),
            Self::Docker => format!("docker build -f Containerfile -t {image} ."),
        }
    }

    fn run(self, setup: &Setup) -> String {
        let (word, userns) = match self {
            Self::Podman => ("podman", " --userns=keep-id:uid=10001,gid=10001"),
            Self::Docker => ("docker", ""),
        };
        let port = setup.port;
        let mut line = format!(
            "{word} run --rm --read-only --tmpfs /tmp --stop-timeout 30{userns} -p {port}:{port}/udp"
        );
        if setup.http_tcp {
            let _ = write!(line, " -p {port}:{port}/tcp");
        }
        for (from, to) in mounts(setup) {
            let _ = write!(line, " -v {from}:{to}:ro");
        }
        let image = &setup.image;
        let _ = write!(line, " -v {image}-data:/data {image}");
        line
    }
}

/// The path in the image of a path of `vector.toml`.
fn inside(path: &str) -> String {
    match path.starts_with('/') {
        true => path.to_owned(),
        false => format!("/app/{}", path.strip_prefix("./").unwrap_or(path)),
    }
}

/// The path on the developer's computer of a path of `vector.toml`. For an
/// absolute one, which is a path of the server, the usual file of `certs/`.
fn outside(path: &str, usual: &str) -> String {
    match path.starts_with('/') {
        true => format!("./certs/{usual}"),
        false => format!("./{}", path.strip_prefix("./").unwrap_or(path)),
    }
}

/// The files that a run mounts read-only: certificate, key and key of secrets.
fn mounts(setup: &Setup) -> Vec<(String, String)> {
    let mut all = vec![
        (outside(&setup.cert, "server.pem"), inside(&setup.cert)),
        (outside(&setup.key, "server.key"), inside(&setup.key)),
    ];
    if setup.sealed {
        all.push(("./.vector/keys/release.key".into(), "/run/secrets/vector.key".into()));
    }
    all
}

/// What `new` says after it made the files: the two commands of the program
/// that is there, or that one is needed.
#[must_use]
pub fn commands(program: Option<Program>, setup: &Setup) -> Vec<String> {
    match program {
        Some(program) => vec![program.build(&setup.image), program.run(setup)],
        None => vec!["Podman or Docker is needed to build the container file".into()],
    }
}

/// The program of this computer.
#[must_use]
pub fn installed_program() -> Option<Program> {
    Program::pick(|name| {
        Command::new(name).arg("--version").output().is_ok_and(|out| out.status.success())
    })
}

fn containerfile(setup: &Setup) -> String {
    let port = setup.port;
    let tcp = if setup.http_tcp { format!(" {port}/tcp") } else { String::new() };
    // The image has no curl. 404: the server answers, and [pulse] health is off.
    let check = format!(
        "import http.client,ssl,sys; c=http.client.HTTPSConnection('127.0.0.1',{port},timeout=3,\
         context=ssl._create_unverified_context()); c.request('GET','/healthz'); \
         sys.exit(0 if c.getresponse().status in (200,404) else 1)"
    );
    let probe = format!(
        "HEALTHCHECK --interval=30s --timeout=5s --start-period=10s CMD [\"/opt/venv/bin/python\", \"-c\", \"{check}\"]"
    );
    let health = if setup.http_tcp {
        format!(
            "# GET /healthz ([pulse] enabled and health; without them a 404 counts as alive).\n\
             # Podman drops this line in its OCI format: give it to run as --health-cmd.\n{probe}"
        )
    } else {
        format!("# No health check: it needs [server] http_tcp = true. Then use this line.\n# {probe}")
    };
    let target = setup.target.as_ref().map(|one| format!(", \"{one}\"")).unwrap_or_default();
    CONTAINERFILE
        .replace("@RUN_PODMAN@", &Program::Podman.run(setup))
        .replace("@RUN_DOCKER@", &Program::Docker.run(setup))
        .replace("@IMAGE@", &setup.image)
        .replace("@EXPOSE@", &format!("EXPOSE {port}/udp{tcp}"))
        .replace("@HEALTH@", &health)
        .replace("@TARGET@", &target)
        .replace("@PYTHON@", &format!("{}.{}", setup.python.0, setup.python.1))
        .replace("@PYTHON_IMAGE@", pythons::image(setup.python))
}

/// The service that clients reach: `main`, else the first one.
fn public(services: &[String]) -> Option<&String> {
    services.iter().find(|name| *name == "main").or_else(|| services.first())
}

/// One image, one process for each service, on a network of their own.
fn compose(setup: &Setup) -> String {
    let (image, port) = (&setup.image, setup.port);
    let mut text = String::from(
        "# Made by `vector2 new`. Build the image first (see Containerfile), then:\n\
         #   podman compose up      or      docker compose up\n\
         # Before the first start: vector2 secrets services --flavor release\n\
         # Each service gets ca.crt and its own pair, never ca.key.\n\
         # In release each url must name the service, for example in vector.toml:\n\
         #   [flavors.release.services.NAME]\n\
         #   features = [\"...\"]            # the whole entry is replaced, so repeat them\n\
         #   url = \"https://NAME:9443\"\n\
         # A service that clients call needs a port here; only one has it now.\n\
         # A service added later (vector2 split) must be added here by hand.\n\
         services:\n",
    );
    let shown = public(&setup.services);
    for name in &setup.services {
        let _ = write!(
            text,
            "  \"{name}\":\n    image: \"{image}\"\n    pull_policy: never\n    command: [\"--service\", \"{name}\"]\n    \
             read_only: true\n    tmpfs: [\"/tmp\"]\n    stop_grace_period: 30s\n    \
             networks: [app]\n"
        );
        if shown == Some(name) {
            let _ = write!(text, "    ports:\n      - \"{port}:{port}/udp\"\n");
            if setup.http_tcp {
                let _ = writeln!(text, "      - \"{port}:{port}/tcp\"");
            }
        } else {
            let _ = writeln!(text, "    # ports: [\"{port}:{port}/udp\"]   # only if clients call it");
        }
        text.push_str("    volumes:\n");
        let _ = writeln!(text, "      - \"data-{name}:/data\"");
        for (from, to) in mounts(setup) {
            let _ = writeln!(text, "      - \"{from}:{to}:ro\"");
        }
        let folder = &setup.service_certs;
        for file in ["ca.crt".to_owned(), format!("{name}.crt"), format!("{name}.key")] {
            let path = format!("{folder}/{file}");
            let from = outside(&path, &file);
            let _ = writeln!(text, "      - \"{from}:{}:ro\"", inside(&path));
        }
    }
    text.push_str("networks:\n  app: {}\nvolumes:\n");
    for name in &setup.services {
        let _ = writeln!(text, "  \"data-{name}\": {{}}");
    }
    text
}

/// The files of a `Setup`, as `(path, text)`.
pub(super) fn files(setup: &Setup) -> Vec<(String, String)> {
    let mut all = vec![
        ("Containerfile".to_owned(), containerfile(setup)),
        (".dockerignore".to_owned(), DOCKERIGNORE.to_owned()),
    ];
    if !setup.services.is_empty() {
        all.push(("compose.yaml".to_owned(), compose(setup)));
    }
    all
}
