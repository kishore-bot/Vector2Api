//! `new feature`: the files for an app with and without a database, the fields,
//! the names, and the token of dev.

use std::fs;

use super::names::{Names, check_feature, plural};
use super::new::new_app;
use super::tests::{asked, env, folder, parses, taken, words};
use super::{AppSource, Callers, Shape, Spots, new_feature, wire};
use crate::{NewFeature, Target};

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
    let has = |made: &super::new::Made, end: &str| made.files.iter().any(|one| one.ends_with(end));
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
    assert_eq!(of("movies"), three("Movies", "Movie", "Movie"));
    assert_eq!(of("series"), three("Series", "Series", "SeriesRow"));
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
    for wrong in ["id:int", "tenant_id:str", "created:str", "class:str", "date:date", "A:str", "a b:str", "x\":str", "key:int", "model:str", "version:int"] {
        assert!(parse(&words(&[wrong]), &keywords).is_err(), "{wrong}");
    }
    assert!(parse(&words(&["a:int", "a:str"]), &keywords).is_err());
}

#[test]
fn the_import_of_caller_stays_below_a_docstring_and_the_future() {
    let text = "\"\"\"The app.\"\"\"\n\nfrom __future__ import annotations\n\nfrom vector2 import App, Wrapped\n\napp = App(a, answer=Wrapped)\n";
    let after = |needle: &str| text.find(needle).expect("there") + needle.len();
    let spots = Spots {
        after_arguments: Some(after("App(a")),
        first_keyword: Some(after("App(a, ")),
        after_last: Some(after("answer=Wrapped")),
        after_imports: Some(after("App, Wrapped")),
        ..Spots::of(after("answer=Wrapped"))
    };
    let out = wire(text, &spots, "b", Some("dev-1")).expect("wired");
    assert!(out.starts_with("\"\"\"The app.\"\"\"\n\nfrom __future__ import annotations\n"), "{out}");
    assert!(out.contains("App, Wrapped\nfrom vector2 import Caller\nfrom features.b import b\n"), "{out}");
    assert!(out.contains("App(a, b, answer=Wrapped, tokens={"), "{out}");
    parses("app.py", &out);
}
