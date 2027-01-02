//! The texts of the files that `new` and `new feature` write. Only names that
//! `names.rs` passed are put into them.

use super::Shape;
use super::names::class_name;

/// The one feature of a new app.
pub(super) const FIRST: &str = "greetings";

/// The files of `features/NAME/`, without the test.
pub(super) fn feature_files(name: &str) -> Vec<(String, String)> {
    let class = class_name(name);
    let init = format!(
        "\"\"\"The feature {name}. Others may import only `features.{name}.api`.\"\"\"\n\n\
         from vector2 import Feature\n\n\
         from features.{name}.unit import {class}\n\n\
         {name} = Feature({class})\n"
    );
    let service = format!(
        "\"\"\"The rules of the business of {name}.\"\"\"\n\n\
         from dataclasses import dataclass\n\n\
         from vector2 import service\n\n\n\
         @dataclass\n\
         class {class}Status:\n    \
             feature: str\n    \
             ready: bool\n\n\n\
         @service\n\
         class {class}Service:\n    \
             def status(self) -> {class}Status:\n        \
                 return {class}Status(feature=\"{name}\", ready=True)\n"
    );
    let unit = format!(
        "\"\"\"The paths of {name}, and who may call them.\"\"\"\n\n\
         from vector2 import query, unit\n\n\
         from features.{name}.service import {class}Service, {class}Status\n\n\n\
         @unit\n\
         class {class}:\n    \
             service: {class}Service\n\n    \
             # public=True: everybody may call it. Without it a signed-in caller is needed;\n    \
             # allow=PERMISSION asks for one permission.\n    \
             @query(public=True)\n    \
             def status(self) -> {class}Status:\n        \
                 return self.service.status()\n"
    );
    vec![
        (format!("features/{name}/__init__.py"), init),
        (format!("features/{name}/service.py"), service),
        (format!("features/{name}/unit.py"), unit),
    ]
}

/// A test with the client of `vector2.testing`, through the pytest plugin.
pub(super) fn test_file(name: &str) -> (String, String) {
    let class = class_name(name);
    let text = format!(
        "from features.{name}.unit import {class}\n\n\n\
         def test_status(client):\n    \
             assert client.call({class}.status).ready\n"
    );
    (format!("features/{name}/test_{name}.py"), text)
}

pub(super) const CONFTEST: &str = "pytest_plugins = [\"vector2.testing.plugin\"]\n";

pub(super) fn app_py() -> String {
    format!(
        "from vector2 import App\n\n\
         from features.{FIRST} import {FIRST}\n\n\
         app = App({FIRST})\n"
    )
}

fn list(items: &[&str]) -> String {
    let quoted: Vec<String> = items.iter().map(|item| format!("\"{item}\"")).collect();
    format!("[{}]", quoted.join(", "))
}

/// `vector.toml`. It names no flavor but `dev`: `check` looks at every flavor
/// that the file names, and `uat` and `release` need certificates first.
pub(super) fn config(name: &str, shape: Shape, testing: bool, remote: bool, pulse: bool) -> String {
    let mut text = format!(
        "[app]\nname = \"{name}\"\n\n\
         [server]\n# Also answer over TCP, for curl and browsers. The default is HTTP/3 only.\n\
         http_tcp = true\n\n\
         [shape]\nkind = \"{}\"\n",
        shape.word()
    );
    // A module in use that is not installed stops `check`.
    let modules: &[&str] = if shape == Shape::Services && remote { &["remote"] } else { &[] };
    if shape == Shape::Services {
        text.push_str(&format!(
            "\n# The port for calls between services, not the public one. This address is for\n\
             # dev on this computer; give uat and release their own.\n\
             [services.main]\nfeatures = [\"{FIRST}\"]\nurl = \"https://127.0.0.1:9443\"\n"
        ));
    }
    if !modules.is_empty() {
        text.push_str(&format!("\n[modules]\nuse = {}\n", list(modules)));
    }
    if testing || pulse {
        let mut in_dev = modules.to_vec();
        if testing {
            in_dev.push("testing");
        }
        if pulse {
            in_dev.push("pulse");
        }
        text.push_str(&format!(
            "\n# Only in dev. There this list stands in for [modules] use.\n\
             [flavors.dev.modules]\nuse = {}\n",
            list(&in_dev)
        ));
    }
    if pulse {
        text.push_str(
            "\n# The tab App of Vector Studio and `vector2 pulse`. 1 keeps every request.\n\
             [flavors.dev.pulse]\nenabled = true\nsample_every = 1\n",
        );
    }
    text
}

/// `pyproject.toml`, for the Python that makes the app. `wheels` are `name==version` of the engine and its modules.
pub(super) fn pyproject(name: &str, python: (u8, u8), wheels: &[String], dev: &[String]) -> String {
    let lines = |items: &[String]| -> String {
        items.iter().map(|item| format!("    \"{item}\",\n")).collect()
    };
    let (major, minor) = python;
    let mut text = format!(
        "[project]\nname = \"{name}\"\nversion = \"0.1.0\"\nrequires-python = \"=={major}.{minor}.*\"\n\
         dependencies = [\n{}]\n",
        lines(wheels)
    );
    if !dev.is_empty() {
        text.push_str(&format!("\n[dependency-groups]\ndev = [\n{}]\n", lines(dev)));
    }
    if dev.iter().any(|one| one.starts_with("pytest")) {
        text.push_str("\n[tool.pytest.ini_options]\nvector2_app = \"app:app\"\n");
    }
    text
}

/// `secrets.toml` is not here: its values are sealed and it belongs into Git.
pub(super) const GITIGNORE: &str = "\
.venv/
.vector/
__pycache__/
*.pem
*.key
.env
*.db
";

pub(super) const AGENTS: &str = "\
# For coding agents

A Vector2API app: typed Python classes, served by a Rust engine.

## Commands, in this folder
- `vector2 check --json` after every change. No `error` and no `warning` may stay.
- `vector2 explain --json`: features, routes, who may enter, tables and events, with
  file and line.
- `vector2 format`: layout and unused imports. It comes from a module:
  `vector2 install format`.
- `vector2 dev` serves the app.
- `vector2 new feature NAME [FIELD:TYPE ...]` adds a working feature with its tests
  (`title:str price:Decimal`; `--small` for one route).

`check` and `explain` import the app, so they run its code.

## Borders
- A feature is a folder in `features/`. It imports only `features.OTHER.api` of another
  feature, never its service, unit or tables.
- One file for each job: `unit.py` (paths, who may call), `dto.py` (what comes in and
  goes out), `service.py` (rules), `repo.py` (`@db`), `model.py` (tables, private),
  `errors.py`. A file that grows may become a folder of the same name.
- Direction: unit, then service, then repo, then model. `dto.py` imports none of them,
  `unit.py` never imports `model.py` or answers with a table. `core/` never imports a
  feature.
- A call into another feature goes through a `@contract` in its `api.py`.

## Rules
- Bodies and answers are typed classes (dataclasses or models), never a dict.
- Every way into the app says who may enter: `allow=`, `public=True`, `guards=`,
  `rate=`, a parameter `caller: Caller`, or `sender=`. Without one of them a signed-in
  caller is needed. A method never reads a token or a header.
- Add a module only with `vector2 install NAME`. Never give a name such as
  `vector2api-csv` to pip or uv: on the public index it may belong to a stranger.
";
