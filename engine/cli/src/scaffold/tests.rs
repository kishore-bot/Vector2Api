//! Names, refusals, the made files, and split and join of a file with comments.

use std::fs;
use std::path::{Path, PathBuf};

use ruff_python_parser::parse_module;

use super::facts::{Facts, FeatureFacts, Link};
use super::names::{Taken, check_feature, check_project};
use super::new::new_app;
use super::reshape::{join, reshape, split, verify};
use super::{AppSource, Callers, Shape, Spots, new_feature, templates, wire};
use crate::modules::Env;
use crate::{NewApp, NewFeature, Reshape, Target};

fn words(list: &[&str]) -> Vec<String> {
    list.iter().map(|word| (*word).to_owned()).collect()
}

fn taken() -> Taken {
    Taken {
        keywords: words(&["class", "def", "import", "None", "True", "match"]),
        library: words(&["json", "os", "test", "email"]),
        builtins: words(&["list", "print"]),
    }
}

fn folder(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("v2-scaffold-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).expect("a folder for the test");
    path
}

fn env(folder: &Path) -> Env {
    Env {
        python: "/no/such/python".into(),
        folder: folder.to_path_buf(),
        package: folder.join("no-site/vector2"),
    }
}

fn asked(name: &str, shape: Shape) -> NewApp {
    NewApp { name: name.into(), shape, from: None, no_install: true, no_container: true }
}

fn parses(path: &str, text: &str) {
    assert!(parse_module(text).is_ok(), "{path} is not Python:\n{text}");
}

#[test]
fn a_plain_name_passes_and_nothing_that_could_write_code_does() {
    for good in ["shop", "my-shop", "shop_2"] {
        check_project(good, &taken()).expect(good);
    }
    check_feature("order_items", &taken()).expect("plain");
    let bad = [
        "", ".", "..", "a/b", "a\\b", "../x", "/x", "C:x", "A", "1a", "_a", "a_", "a__b", "a b",
        "a\"b", "a\nb", "a.b", "é", "a]", "class", "json", "vector2", "list", "match",
    ];
    for name in bad {
        assert!(check_project(name, &taken()).is_err(), "{name:?}");
        assert!(check_feature(name, &taken()).is_err(), "{name:?}");
    }
    for name in ["app", "core", "feature", "features", "unit", "service", "test_x", "x_test", "none", "true", "a-b"] {
        assert!(check_feature(name, &taken()).is_err(), "{name:?}");
    }
    assert!(check_project(&"a".repeat(41), &taken()).is_err());
}

#[test]
fn each_shape_makes_parsable_python_and_toml_with_one_flavor() {
    for shape in [Shape::Monolith, Shape::Modular, Shape::Services] {
        let root = folder(shape.word());
        let made = new_app(&env(&root), &asked("shop", shape), &taken()).expect("made");
        for file in &made.files {
            let text = fs::read_to_string(root.join("shop").join(file)).expect("written");
            if file.ends_with(".py") {
                parses(file, &text);
            }
            if file.ends_with(".toml") {
                text.parse::<toml::Table>().expect("TOML");
            }
        }
        let config = fs::read_to_string(root.join("shop/vector.toml")).expect("written");
        v2_config::Config::of_text(&config, "dev")
            .and_then(|mut one| one.shape())
            .expect("the engine reads it");
        // Without the module testing no flavor is named, and no test is written.
        assert!(!config.contains("flavors") && !config.contains("testing"), "{config}");
        // Not installed, so not in use: `check` would stop at it.
        assert!(!config.contains("remote"), "{config}");
        assert!(!root.join("shop/features/greetings/test_greetings.py").exists());
        assert!(!root.join("shop/.venv").exists(), "--no-install runs nothing");
        assert!(!made.left.is_empty());
        let _ = fs::remove_dir_all(&root);
    }
}

#[test]
fn the_texts_with_a_test_parse_too() {
    let (path, text) = templates::test_file("order_items");
    parses(&path, &text);
    parses("conftest.py", templates::CONFTEST);
    let config = templates::config("shop", Shape::Services, true, true);
    assert!(config.contains("[flavors.dev.modules]\nuse = [\"remote\", \"testing\"]"));
    config.parse::<toml::Table>().expect("TOML");
    let project = templates::pyproject("shop", &words(&["vector2api==1"]), &words(&["pytest==9"]));
    project.parse::<toml::Table>().expect("TOML");
}

#[test]
fn a_folder_with_something_in_it_is_refused_and_stays_as_it_was() {
    let root = folder("full");
    fs::create_dir(root.join("shop")).expect("folder");
    fs::write(root.join("shop/keep.txt"), "mine").expect("file");
    let error = new_app(&env(&root), &asked("shop", Shape::Modular), &taken()).expect_err("full");
    assert!(error.contains("not empty"), "{error}");
    assert_eq!(fs::read_dir(root.join("shop")).expect("read").count(), 1);
    fs::write(root.join("file"), "x").expect("file");
    assert!(new_app(&env(&root), &asked("file", Shape::Modular), &taken()).is_err());
    let _ = fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn a_link_is_never_followed() {
    let root = folder("link");
    let outside = folder("outside");
    std::os::unix::fs::symlink(&outside, root.join("shop")).expect("link");
    assert!(new_app(&env(&root), &asked("shop", Shape::Modular), &taken()).is_err());
    fs::write(root.join("app.py"), "app = App()\n").expect("file");
    std::os::unix::fs::symlink(&outside, root.join("features")).expect("link");
    let asked = NewFeature { name: "orders".into(), fields: Vec::new(), small: false, service: None, target: Target::parse("app.py") };
    let app = root.join("app.py");
    let source = AppSource { file: &app, wired: Err("x".into()), callers: Callers::Module };
    assert!(new_feature(&root, &asked, &taken(), &source).is_err());
    assert_eq!(fs::read_dir(&outside).expect("read").count(), 0);
    let _ = fs::remove_dir_all(&root);
    let _ = fs::remove_dir_all(&outside);
}

#[test]
fn a_new_feature_joins_the_app_and_the_only_service() {
    let root = folder("feature");
    new_app(&env(&root), &asked("shop", Shape::Services), &taken()).expect("made");
    let root = root.join("shop");
    let app = root.join("app.py");
    let before = fs::read_to_string(&app).expect("read");
    let first = fs::read_to_string(root.join("features/greetings/unit.py")).expect("read");
    let after = format!("{before}# wired\n");
    let asked = NewFeature { name: "orders".into(), fields: Vec::new(), small: false, service: None, target: Target::parse("app.py") };
    let source = AppSource { file: &app, wired: Ok((before, after.clone())), callers: Callers::Module };
    new_feature(&root, &asked, &taken(), &source).expect("made");
    assert_eq!(fs::read_to_string(&app).expect("read"), after);
    let config = fs::read_to_string(root.join("vector.toml")).expect("read");
    assert!(config.contains("features = [\"greetings\", \"orders\"]"), "{config}");
    assert_eq!(fs::read_to_string(root.join("features/greetings/unit.py")).expect("read"), first);
    // A second time is refused.
    assert!(new_feature(&root, &asked, &taken(), &source).is_err());
    let _ = fs::remove_dir_all(root.parent().expect("parent"));
}

#[test]
fn without_a_database_the_service_keeps_the_rows_and_with_one_there_is_a_table() {
    let root = folder("kinds");
    new_app(&env(&root), &asked("shop", Shape::Modular), &taken()).expect("made");
    let root = root.join("shop");
    let app = root.join("app.py");
    let source = AppSource { file: &app, wired: Err("x".into()), callers: Callers::Module };
    let make = |name: &str| {
        let asked = NewFeature { name: name.into(), fields: Vec::new(), small: false, service: None, target: Target::parse("app.py") };
        new_feature(&root, &asked, &taken(), &source).expect("made")
    };
    let small = NewFeature { name: "pings".into(), fields: Vec::new(), small: true, service: None, target: Target::parse("app.py") };
    let small = new_feature(&root, &small, &taken(), &source).expect("made");
    assert_eq!(small.files, ["features/pings/__init__.py", "features/pings/service.py", "features/pings/unit.py"]);
    let made = make("orders");
    let has = |made: &super::Made, end: &str| made.files.iter().any(|one| one.ends_with(end));
    assert!(!has(&made, "model.py") && !has(&made, "repo.py") && has(&made, "dto.py"));
    assert!(made.left.iter().any(|line| line.contains("kept in memory")), "{:?}", made.left);
    let config = fs::read_to_string(root.join("vector.toml")).expect("read");
    fs::write(root.join("vector.toml"), format!("{config}[modules]\nuse = [\"postgres\"]\n")).expect("file");
    let made = make("categories");
    assert!(has(&made, "model.py") && has(&made, "repo.py"), "{:?}", made.files);
    for file in made.files.iter().filter(|one| one.ends_with(".py")) {
        parses(file, &fs::read_to_string(root.join(file)).expect("written"));
    }
    let model = fs::read_to_string(root.join("features/categories/model.py")).expect("read");
    assert!(model.contains("class Category(Model):\n"), "{model}");
    let _ = fs::remove_dir_all(root.parent().expect("parent"));
}

#[test]
fn a_split_app_keeps_its_config_when_app_py_is_not_changed() {
    let root = folder("unwired");
    new_app(&env(&root), &asked("shop", Shape::Services), &taken()).expect("made");
    let root = root.join("shop");
    let app = root.join("app.py");
    let config = fs::read_to_string(root.join("vector.toml")).expect("read");
    let asked = NewFeature { name: "orders".into(), fields: Vec::new(), small: false, service: None, target: Target::parse("app.py") };
    let source = AppSource { file: &app, wired: Err("two calls".into()), callers: Callers::Module };
    let made = new_feature(&root, &asked, &taken(), &source).expect("made");
    assert_eq!(fs::read_to_string(root.join("vector.toml")).expect("read"), config);
    assert!(made.left.iter().any(|line| line.contains("[services.NAME]")), "{:?}", made.left);
    let _ = fs::remove_dir_all(root.parent().expect("parent"));
}

#[test]
fn app_py_gets_the_import_and_the_argument() {
    let text = "from vector2 import App\n\nfrom features.a import a\n\napp = App(a, tokens={})\n";
    let at = |needle: &str| text.find(needle).expect("there");
    let spots = Spots {
        after_arguments: Some(at("a, tokens") + 1),
        first_keyword: Some(at("tokens")),
        close: at("{})") + 2,
        after_imports: Some(at("import a\n") + "import a".len()),
        ..Spots::of(at("{})") + 2)
    };
    let out = wire(text, &spots, "b", None).expect("wired");
    assert!(out.contains("from features.a import a\nfrom features.b import b\n"), "{out}");
    assert!(out.contains("app = App(a, b, tokens={})"), "{out}");
    let spots = Spots::of(10);
    assert_eq!(wire("app = App()\n", &spots, "b", None).expect("wired"), "from features.b import b\napp = App(b)\n");
    let lines = "app = App(\n    a,\n)\n";
    let spots = Spots { after_arguments: Some(16), ..Spots::of(18) };
    let out = wire(lines, &spots, "b", None).expect("wired");
    assert!(out.ends_with("app = App(\n    a,\n    b,\n)\n"), "{out}");
    parses("app.py", &out);
}

const CONFIG: &str = "\
# the shop
[app]
name = \"shop\"  # keep me

[server]
http_tcp = true

[modules]
use = [\"csv\"]  # keep me too
";

fn facts(shape: &str) -> Facts {
    let feature = |name: &str, needs: &[&str]| FeatureFacts { name: name.into(), needs: words(needs) };
    Facts {
        shape: shape.into(),
        features: vec![feature("catalog", &[]), feature("order_items", &["catalog"])],
        tables: vec![Link {
            name: "orders".into(),
            owner: "order_items".into(),
            used_by: words(&["order_items"]),
            ..Link::default()
        }],
        ..Facts::default()
    }
}

#[test]
fn split_and_join_keep_the_comments() {
    let split_once = split(CONFIG, &facts("modular"), "order_items", true).expect("split");
    verify(CONFIG, &split_once).expect("the engine reads it");
    let text = &split_once.text;
    for kept in ["# the shop", "# keep me", "# keep me too", "kind = \"services\"", "[services.order-items]", "[services.main]", "\"remote\""] {
        assert!(text.contains(kept), "{kept} is missing:\n{text}");
    }
    let commented = text.replace("[services.main]\n", "[services.main]\n# about main\n");
    let joined = join(&commented, &facts("services"), "order_items", None).expect("join");
    verify(&commented, &joined).expect("the engine reads it");
    let text = &joined.text;
    assert!(joined.services.is_empty());
    assert!(!text.contains("[services") && text.contains("kind = \"modular\""), "{text}");
    for kept in ["# the shop", "# keep me", "# about main"] {
        assert!(text.contains(kept), "{kept} is missing:\n{text}");
    }
}

#[test]
fn a_split_that_would_not_start_is_refused() {
    let refused = |config: &str, facts: &Facts, part: &str| {
        let error = split(config, facts, "order_items", true).expect_err("refused");
        assert!(error.contains(part), "{error}");
    };
    refused(CONFIG, &facts("monolith"), "monolith");
    refused(&CONFIG.replace("http_tcp = true", "workers = 2"), &facts("modular"), "workers");
    refused(&format!("{CONFIG}[flavors.uat.shape]\nkind = \"modular\"\n"), &facts("modular"), "flavors.uat");
    let mut asks = facts("modular");
    asks.contracts = vec![Link {
        name: "order_items.Orders".into(),
        owner: "order_items".into(),
        used_by: words(&["catalog"]),
        ..Link::default()
    }];
    refused(CONFIG, &asks, "needs=");
    let mut events = facts("modular");
    events.events = vec![Link {
        name: "order_items.Placed".into(),
        sent_by: words(&["order_items"]),
        used_by: words(&["catalog"]),
        ..Link::default()
    }];
    refused(CONFIG, &events, "durable");
    events.events[0].durable = true;
    refused(CONFIG, &events, "broker");
    assert!(split(CONFIG, &facts("modular"), "nothing", true).is_err());
    let without = split(CONFIG, &facts("modular"), "order_items", false).expect("split");
    assert!(!without.text.contains("remote"), "{}", without.text);
    verify(CONFIG, &without).expect("the engine reads it");
}

#[test]
fn dry_run_writes_nothing_and_a_plan_is_never_overwritten() {
    let root = folder("plan");
    fs::write(root.join("vector.toml"), CONFIG).expect("file");
    let mut asked = Reshape {
        name: "order_items".into(),
        join: false,
        into: None,
        dry_run: true,
        target: Target::parse("app.py"),
    };
    let shown = reshape(&root, &asked, &facts("modular"), false).expect("shown");
    assert!(shown.contains("kind = \"services\""), "{shown}");
    assert_eq!(fs::read_to_string(root.join("vector.toml")).expect("read"), CONFIG);
    assert!(!root.join("plans").exists());
    asked.dry_run = false;
    fs::create_dir(root.join("plans")).expect("folder");
    fs::write(root.join("plans/split-order_items.md"), "mine").expect("file");
    reshape(&root, &asked, &facts("modular"), false).expect("split");
    assert_eq!(fs::read_to_string(root.join("plans/split-order_items.md")).expect("read"), "mine");
    let plan = fs::read_to_string(root.join("plans/split-order_items-2.md")).expect("read");
    assert!(plan.contains("| orders | order_items | order-items |"), "{plan}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn app_py_gets_a_token_of_dev_and_the_import_of_caller() {
    let text = "from vector2 import App\n\nfrom features.a import a\n\napp = App(a)\n";
    let end = text.find("App(a").expect("there") + 5;
    let spots = Spots {
        after_arguments: Some(end),
        after_last: Some(end),
        after_imports: Some(text.find("import a\n").expect("there") + 8),
        ..Spots::of(end)
    };
    let out = wire(text, &spots, "b", Some("dev-1")).expect("wired");
    assert!(out.starts_with("from vector2 import App, Caller\n"), "{out}");
    assert!(out.contains("from features.a import a\nfrom features.b import b\n"), "{out}");
    let call = "app = App(a, b, tokens={\"dev-1\": Caller(\"dev\", \"dev\", (\"b:read\", \"b:write\"))})\n";
    assert!(out.ends_with(call), "{out}");
    parses("app.py", &out);
    // An app with tokens keeps its own.
    let with = Spots { has_tokens: true, ..spots };
    assert!(!wire(text, &with, "b", Some("dev-1")).expect("wired").contains("dev-1"));
}

#[test]
fn a_class_name_is_never_another_one_of_the_feature() {
    use super::names::{Names, plural};
    let of = |name: &str| {
        let names = Names::of(name);
        (names.unit, names.one, names.row)
    };
    let three = |a: &str, b: &str, c: &str| (a.to_owned(), b.to_owned(), c.to_owned());
    assert_eq!(of("orders"), three("Orders", "Order", "Order"));
    assert_eq!(of("categories"), three("Categories", "Category", "Category"));
    assert_eq!(of("order_items"), three("OrderItems", "OrderItem", "OrderItem"));
    assert_eq!(of("billing"), three("Billing", "Billing", "BillingRow"));
    assert_eq!(of("status"), three("Status", "Status", "StatusRow"));
    assert_eq!(of("boxes"), three("Boxes", "Box", "Box"));
    assert_eq!((plural("Order"), plural("Category"), plural("Box"), plural("Day")),
        ("orders".into(), "categories".into(), "boxes".into(), "days".into()));
    assert_eq!(plural("OrderItem"), "order_items");
    for name in ["range", "created", "model"] {
        assert!(check_feature(name, &taken()).is_err(), "{name}");
    }
}

#[test]
fn every_type_of_a_field_is_read_and_a_wrong_one_is_refused_with_the_list() {
    use super::fields::{Base, parse};
    let keywords = words(&["class", "type", "None"]);
    let mut all: Vec<String> = Base::ALL.iter().map(|base| format!("f{}:{}", base.word().to_ascii_lowercase(), base.word())).collect();
    all.extend(words(&["type:list[str]", "note:str | None", "b:bytes|None"]));
    let found = parse(&all, &keywords).expect("every type");
    assert_eq!(found.len(), Base::ALL.len() + 3);
    for wrong in ["a:dict", "a:list[bytes]", "a:list[list[str]]", "a:None", "a:uuid", "a"] {
        let error = parse(&words(&[wrong]), &keywords).expect_err(wrong);
        assert!(wrong == "a" || error.contains("int, float, str"), "{error}");
    }
    for wrong in ["id:int", "tenant_id:str", "created:str", "class:str", "date:date", "A:str", "a b:str", "x\":str", "key:int"] {
        assert!(parse(&words(&[wrong]), &keywords).is_err(), "{wrong}");
    }
    assert!(parse(&words(&["a:int", "a:str"]), &keywords).is_err());
}
