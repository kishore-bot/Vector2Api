//! `vector.toml`: typed sections, flavors, and messages that name the place.

use std::fs;
use std::time::Duration;

use v2_config::{Config, LimitSettings, RowSource, SectionType, free_section, rules};
use v2_schema::{Data, Field, Type, Value};

fn field(name: &str, ty: Type, default: Option<&str>) -> Field {
    Field {
        name: name.into(),
        ty,
        required: default.is_none(),
        default: default.map(|text| text.as_bytes().into()),
    }
}

/// A class with a currency (EUR or USD) and a page (1 to 100, usually 20).
fn shop() -> SectionType {
    let currency = Type::Choice(["EUR", "USD"].map(|c| Value::Text(c.into())).into());
    let page = Type::Int { min: 1, max: 100 };
    SectionType {
        class: "ShopSettings".into(),
        ty: Type::Object(vec![
            field("currency", currency, None),
            field("page", page, Some("20")),
        ]),
        secrets: Vec::new(),
    }
}

fn page(text: &str, flavor: &str) -> Result<Option<i64>, String> {
    let read = || {
        let mut config = Config::of_text(text, flavor)?;
        config.app()?;
        config.server()?;
        config.limits(LimitSettings::default())?;
        let data = config.read("shop", &shop())?;
        config.refuse_unused()?;
        Ok(data)
    };
    match read().map_err(|error: v2_core::StartupError| error.to_string())? {
        Data::Object(values) => Ok(match &values[1] {
            Some(Data::Value(Value::Int(page))) => Some(*page),
            _ => None,
        }),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_flavor_changes_single_values() {
    let text = "[shop]\ncurrency = 'EUR'\npage = 5\n[flavors.release.shop]\npage = 50\n";
    assert_eq!(page(text, "dev"), Ok(Some(5)));
    assert_eq!(page(text, "release"), Ok(Some(50)));
    assert_eq!(page("[shop]\ncurrency = 'USD'", "dev"), Ok(None));
    let wrong = page(text, "prod").unwrap_err();
    assert_eq!(wrong, "there is no flavor 'prod'. Use dev, uat, release");
}

#[test]
fn mistakes_name_the_place() {
    let good = "[shop]\ncurrency = 'EUR'\n";
    for (text, message) in [
        ("[shop]".into(), "vector.toml [shop]: currency: is required"),
        (
            "[shop]\ncurrency = 'GBP'".into(),
            "[shop]: currency: must be one of",
        ),
        (format!("{good}page = 0"), "[shop]: page: must be"),
        (format!("{good}page = '5'"), "page: must be a whole number"),
        (
            format!("{good}page = nan"),
            "[shop]: page must be a finite number",
        ),
        (format!("{good}pge = 5"), "pge: "),
        (format!("{good}[shpo]"), "has [shpo], but nothing uses it"),
        (
            format!("{good}[flavors.dev.shpo]"),
            "has [shpo], but nothing uses it",
        ),
        (
            format!("{good}[flavors.prod]"),
            "[flavors.prod] is unknown. Use dev, uat, release",
        ),
        (
            format!("{good}[flavors.dev.shop]\npage = 0"),
            "[shop] for dev: page: must be",
        ),
        (
            format!("{good}[flavors]\nx = 1"),
            "flavors.x must be in a section",
        ),
        (
            format!("name = 'x'\n{good}"),
            "name must be in a section, such as [app]",
        ),
        (
            format!("{good}[server]\nport = 99999"),
            "[server]: port: must be",
        ),
        (
            format!("{good}[server]\nloop = 'x'"),
            "[server]: loop: must be one of",
        ),
        (
            format!("{good}[limits]\nmax_inflght = 5"),
            "[limits]: max_inflght: ",
        ),
        (
            format!("{good}[limits]\nmax_inflight = 0"),
            "[limits]: max_inflight: must be",
        ),
        (
            format!("{good}[limits]\ntenant_rate = 0"),
            "[limits]: tenant_rate: must be",
        ),
        (
            format!("{good}[limits]\ndrain = -1"),
            "[limits]: drain: must be",
        ),
    ] {
        let error = page(&text, "dev").expect_err(&text);
        assert!(error.contains(message), "{text}\n{error}\nwants {message}");
    }
}

#[test]
fn a_broken_file_shows_the_line_and_nothing_of_the_text() {
    let error = page("[shop]\npassword = 'in-the-open\n", "dev").unwrap_err();
    assert_eq!(error, "vector.toml:2: Invalid TOML");
}

#[test]
fn a_path_of_windows_in_double_quotes_is_told() {
    let hint = "vector.toml:2: Invalid TOML. Inside \"...\" write a path with /, or put it in '...'";
    for path in [r"C:\Users\ann\app.db", r"D:\data\app.db"] {
        let error = page(&format!("[db]\nname = \"{path}\"\n"), "dev").unwrap_err();
        assert_eq!(error, hint);
        assert!(!page(&format!("[db]\nname = '{path}'\n"), "dev").unwrap_err().contains("Invalid TOML"));
    }
}

#[test]
fn two_classes_cannot_read_one_section() {
    let mut config = Config::of_text("[shop]\ncurrency = 'EUR'", "dev").unwrap();
    config.read("shop", &shop()).unwrap();
    config.read("shop", &shop()).unwrap();
    let other = SectionType {
        class: "Other".into(),
        ..shop()
    };
    let error = config.read("shop", &other).unwrap_err().to_string();
    assert_eq!(
        error,
        "ShopSettings and Other both read [shop]. Keep one of them."
    );
}

#[test]
fn reserved_names() {
    assert!(free_section("shop"));
    for name in ["server", "limits", "app", "flavors", "my shop", "", "1a"] {
        assert!(!free_section(name), "{name}");
    }
}

#[test]
fn a_missing_file_is_empty_until_something_needs_a_value() {
    let folder = tempfile::tempdir().unwrap();
    let mut config = Config::open(folder.path(), "dev", false).unwrap();
    assert_eq!(config.server().unwrap().port, 8443);
    let error = config.read("shop", &shop()).unwrap_err().to_string();
    assert_eq!(
        error,
        "ShopSettings needs [shop], but there is no vector.toml"
    );
}

#[test]
fn the_file_wins_over_the_limits_in_the_code() {
    let code = LimitSettings {
        max_inflight: 7,
        max_queue: 9,
        ..LimitSettings::default()
    };
    let text = "[limits]\nmax_queue = 5\nmax_wait = 1.5\nmax_memory = 1000";
    let mut config = Config::of_text(text, "dev").unwrap();
    let limits = config.limits(code.clone()).unwrap();
    let wanted = LimitSettings {
        max_queue: 5,
        max_wait: Duration::from_millis(1500),
        max_memory: Some(1000),
        ..code
    };
    assert_eq!(limits, wanted);

    let rows = config.rows();
    let row = |name: &str| {
        let row = rows.iter().find(|row| row.name == name).unwrap();
        (row.value.as_str(), row.from.clone())
    };
    assert_eq!(row("limits.max_inflight"), ("7", RowSource::Code));
    assert_eq!(row("limits.max_queue"), ("5", RowSource::AllFlavors));
    assert_eq!(row("limits.drain"), ("10", RowSource::Default));
    assert_eq!(row("limits.max_work"), ("64", RowSource::Default));
    assert_eq!(row("limits.tenant_rate"), ("null", RowSource::Default));
}

#[test]
fn the_limits_of_once_are_read_and_bounded() {
    let mut config = Config::of_text("[limits]\nonce_hours = 2\nonce_answer_bytes = 100", "dev").unwrap();
    let limits = config.limits(LimitSettings::default()).unwrap();
    assert_eq!((limits.once_hours, limits.once_answer_bytes), (2, 100));
    assert_eq!(limits.once_key, 255);
    let mut config = Config::of_text("[limits]\nonce_key = 200", "dev").unwrap();
    assert_eq!(config.limits(LimitSettings::default()).unwrap().once_key, 200);
    for wrong in ["once_hours = 0", "once_answer_bytes = 8388609", "once_key = 0", "once_key = 256"] {
        let mut config = Config::of_text(&format!("[limits]\n{wrong}"), "dev").unwrap();
        assert!(config.limits(LimitSettings::default()).is_err(), "{wrong}");
    }
}

#[test]
fn an_empty_limits_section_keeps_every_default() {
    let mut config = Config::of_text("", "dev").unwrap();
    let limits = config.limits(LimitSettings::default()).unwrap();
    assert_eq!(limits, LimitSettings::default());
}

#[test]
fn every_flavor_sees_the_same_classes() {
    let text =
        "[shop]\ncurrency = 'EUR'\n[flavors.uat.shop]\npage = 3\n[flavors.release.shop]\npage = 0";
    let mut config = Config::of_text(text, "dev").unwrap();
    config.read("shop", &shop()).unwrap();
    assert_eq!(config.flavors(), ["dev", "uat", "release"]);
    let uat = config.for_flavor("uat").unwrap().rows();
    assert_eq!(uat[1].value, "3");
    assert_eq!(uat[1].from, RowSource::Flavor("uat".into()));
    let found = rules::check_all(&config);
    let wrong = found.iter().find(|one| one.flavor == "release").unwrap();
    assert!(wrong.refused && wrong.message.contains("[shop] for release: page"));
}

#[test]
fn a_real_server_needs_a_certificate() {
    let folder = tempfile::tempdir().unwrap();
    let text = "[server]\nport = 1\n\n[flavors.release.server]\nkey = 'k.pem'\ncert = 'c.pem'\n";
    fs::write(folder.path().join("vector.toml"), text).unwrap();
    let open = |flavor| Config::open(folder.path(), flavor, true).unwrap();
    assert_eq!(rules::enforce(&mut open("dev")).unwrap(), []);
    assert_eq!(rules::enforce(&mut open("release")).unwrap(), []);
    let error = rules::enforce(&mut open("uat")).unwrap_err().to_string();
    assert_eq!(
        error,
        "cannot start uat, a rule is broken: server.cert: set cert and key in [server]. Only dev \
         makes its own certificate. To try the app here: vector2 dev (vector.toml line 1)"
    );
    let release = open("release");
    assert_eq!(
        rules::line_of(&release, "server", "cert"),
        "vector.toml line 6"
    );
    let cert = open("release").server().unwrap().cert.unwrap();
    assert_eq!(cert, folder.path().join("c.pem"));
}
