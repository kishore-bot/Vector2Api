use std::sync::atomic::{AtomicU64, Ordering};

use super::*;

const EN: &str = r#"
greeting = "Hello"
welcome = "Hello {name}"

[items]
one = "{count} item"
other = "{count} items"

[error]
E_NOT_FOUND = "Not found"
"#;

const DE: &str = r#"
greeting = "Hallo"
welcome = "Hallo {name}"

[items]
one = "{count} Gegenstand"
other = "{count} Gegenstände"

[error]
E_NOT_FOUND = "Nicht gefunden"
"#;

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Project(std::path::PathBuf);

impl Project {
    fn new() -> Self {
        let base = std::env::temp_dir();
        let path = loop {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = base.join(format!("v2-languages-{}-{id}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => break path,
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => panic!("temporary project: {error}"),
            }
        };
        fs::create_dir(path.join("locales")).expect("create locales");
        Self(path)
    }

    fn write(&self, tag: &str, text: &str) {
        fs::write(self.0.join("locales").join(format!("{tag}.toml")), text).expect("write catalog");
    }

    fn load(&self) -> Result<Catalog, String> {
        Catalog::load(&self.0, "en", &strings(&["de", "en"]), &strings(&[
            "greeting", "welcome(name)", "items(count)", "error.E_NOT_FOUND",
        ]))
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        for tag in ["en", "de", "pt-BR"] {
            let _ = fs::remove_file(self.0.join("locales").join(format!("{tag}.toml")));
        }
        let _ = fs::remove_dir(self.0.join("locales"));
        let _ = fs::remove_dir(&self.0);
    }
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|&value| value.to_owned()).collect()
}

fn pair(key: &str, value: &str) -> (String, String) {
    (key.to_owned(), value.to_owned())
}

#[test]
fn header_quality_wildcard_and_language_subtags() {
    let project = Project::new();
    project.write("en", EN);
    project.write("de", DE);
    project.write("pt-BR", EN);
    let catalog = Catalog::load(&project.0, "en", &strings(&["de", "pt-BR"]), &strings(&[
        "greeting", "welcome(name)", "items(count)", "error.E_NOT_FOUND",
    ])).expect("load catalogs");
    assert_eq!(catalog.tags(), strings(&["en", "de", "pt-BR"]));
    for (header, picked) in [
        ("en;q=0.4, de-AT;q=0.9", "de"),
        ("de;q=0.4, en;q=0.4", "de"),
        ("PT-br;q=0.9, de;q=0.2", "pt-BR"),
        ("xx;q=1, de;q=0.4", "de"),
        ("de;q=0, pt-BR;q=0.2", "pt-BR"),
        ("de;q=NaN, pt-BR;q=0.2", "pt-BR"),
        ("*;q=0.8, de;q=0.1", "en"),
        ("*;q=0.8, de;q=0.9", "de"),
        ("*", "en"),
        ("", "en"),
    ] {
        assert_eq!(catalog.choose(header), picked, "{header}");
    }
    let many = format!("{}de", "xx,".repeat(MAX_RANGES));
    assert_eq!(catalog.choose(&many), "en");
    assert_eq!(catalog.choose(&format!("de,{}", "x".repeat(MAX_HEADER))), "en");
}

#[test]
fn plain_dotted_and_plural_messages_keep_values_literal() {
    let project = Project::new();
    project.write("en", EN);
    project.write("de", DE);
    let catalog = project.load().expect("load catalogs");
    assert_eq!(catalog.text("de-AT", "greeting", &[]).expect("text"), "Hallo");
    assert_eq!(catalog.text("ja", "error.E_NOT_FOUND", &[]).expect("text"), "Not found");
    let name = pair("name", "{never_expanded}<value>");
    assert_eq!(catalog.text("en", "welcome", &[name]).expect("text"), "Hello {never_expanded}<value>");
    assert_eq!(catalog.text("en", "items", &[pair("count", "1")]).expect("text"), "1 item");
    assert_eq!(catalog.text("de", "items", &[pair("count", "4")]).expect("text"), "4 Gegenstände");
    assert!(catalog.text("en", "items", &[pair("count", "private text")]).is_err_and(|error| !error.contains("private text")));
    assert!(catalog.text("en", "welcome", &[]).is_err());
    assert!(catalog.text("en", "private key", &[]).is_err_and(|error| !error.contains("private key")));
    std::thread::scope(|scope| {
        let english = scope.spawn(|| catalog.text("en", "greeting", &[]));
        let german = scope.spawn(|| catalog.text("de", "greeting", &[]));
        assert_eq!(english.join().expect("thread").expect("text"), "Hello");
        assert_eq!(german.join().expect("thread").expect("text"), "Hallo");
    });
}

#[test]
fn a_missing_catalog_or_translation_is_an_error() {
    let project = Project::new();
    project.write("en", EN);
    assert!(project.load().is_err_and(|error| error.contains("de.toml") && error.contains("missing catalog")));
    project.write("de", &DE.replace("greeting = \"Hallo\"", ""));
    assert!(project.load().is_err_and(|error| error.contains("de.toml") && error.contains("greeting")));
}

#[test]
fn startup_rejects_unusable_templates_and_does_not_echo_toml() {
    let project = Project::new();
    project.write("en", EN);
    for (toml, detail) in [
        (DE.replace("{name}", "{not_declared}"), "undeclared placeholder"),
        (DE.replace("{name}", "ohne Name"), "every declared placeholder"),
        (DE.replace("{name}", "{name.__class__}"), "plain {name}"),
        (DE.replace("{count} Gegenstände", "viele Gegenstände"), "every declared placeholder"),
        (DE.replace("Nicht gefunden", "Nicht {name} gefunden"), "undeclared placeholder"),
        (DE.replace("other =", "few ="), "both one and other"),
        (DE.replace("E_NOT_FOUND", "E_MISTYPED"), "declare the catalog message"),
        ("greeting = \"private text".to_owned(), "invalid TOML"),
    ] {
        project.write("de", &toml);
        let error = project.load().err().expect("bad catalog");
        assert!(error.contains(detail), "{error}");
        assert!(!error.contains("private text"));
    }
    assert!(Catalog::load(&project.0, "en", &[], &strings(&["error.E_BAD(name)"])).is_err());
    assert!(Catalog::load(&project.0, "en", &[], &strings(&["error.not_found"])).is_err());
    assert!(Catalog::load(&project.0, "../en", &[], &[]).is_err());
}

#[test]
fn catalog_and_rendered_message_sizes_are_bounded() {
    let project = Project::new();
    project.write("en", &format!("greeting = \"{}\"", "x".repeat(MAX_CATALOG as usize)));
    let keys = strings(&["greeting"]);
    assert!(Catalog::load(&project.0, "en", &[], &keys).is_err_and(|error| error.contains("256 KiB")));
    project.write("en", &format!("welcome = \"{}\"", "{name}".repeat(5)));
    let keys = strings(&["welcome(name)"]);
    let catalog = Catalog::load(&project.0, "en", &[], &keys).expect("load catalog");
    assert!(catalog.text("en", "welcome", &[pair("name", &"x".repeat(4096))]).is_err_and(|error| error.contains("16 KiB")));
}
