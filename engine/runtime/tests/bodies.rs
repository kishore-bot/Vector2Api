//! JSON bodies: what fits, what does not, and how it is reported.

use v2_core::error::invalid;
use v2_router::{Param, QuerySchema};
use v2_schema::{Data, Field, Type, Value};
use v2_schema::{MAX_PROBLEMS, parse_json};

fn text(max_len: usize) -> Type {
    let min_len = 0;
    Type::Text {
        min_len,
        max_len,
        rule: None,
    }
}

fn list(item: Type, max_len: usize) -> Type {
    let item = Box::new(item);
    let min_len = 1;
    Type::List {
        item,
        min_len,
        max_len,
        unique: false,
    }
}

fn field(name: &str, ty: Type, required: bool) -> Field {
    let name = name.into();
    Field {
        name,
        ty,
        required,
        default: None,
    }
}

fn order() -> Type {
    let line = Type::Object(vec![
        field("product", text(10), true),
        field("quantity", Type::Int { min: 1, max: 99 }, true),
    ]);
    Type::Object(vec![
        field("customer", text(20), true),
        field("note", Type::Nullable(Box::new(text(20))), false),
        field("lines", list(line, 3), true),
    ])
}

/// `field: message` for every problem.
fn problems(ty: &Type, json: &str) -> Vec<String> {
    let found = parse_json(ty, json.as_bytes()).expect_err(json);
    found
        .iter()
        .map(|p| format!("{}: {}", p.field, p.message))
        .collect()
}

fn value(v: Value) -> Data {
    Data::Value(v)
}

#[test]
fn a_fitting_body_is_read_in_field_order() {
    let json = r#" {"lines":[{"quantity":2,"product":"t\u00e9a"}],"customer":"Ana"} "#;
    let line = Data::Object(vec![
        Some(value(Value::Text("téa".into()))),
        Some(value(Value::Int(2))),
    ]);
    let customer = value(Value::Text("Ana".into()));
    let expected = |note| {
        Data::Object(vec![
            Some(customer.clone()),
            note,
            Some(Data::List(vec![line.clone()])),
        ])
    };
    // A field that was left out differs from a field that is null.
    assert_eq!(parse_json(&order(), json.as_bytes()), Ok(expected(None)));
    let json = json.replacen('{', r#"{"note":null,"#, 1);
    assert_eq!(
        parse_json(&order(), json.as_bytes()),
        Ok(expected(Some(value(Value::Null))))
    );
}

#[test]
fn every_problem_is_reported_with_its_place() {
    let json = r#"{"customer":7,"colour":"red","lines":[
        {"product":"tea","quantity":0},{"quantity":1.0,"product":"12345678901"},{"product":null}]}"#;
    assert_eq!(
        problems(&order(), json),
        [
            "customer: must be text",
            "colour: is not a known field",
            "lines[0].quantity: must be at least 1",
            "lines[1].quantity: must be a whole number",
            "lines[1].product: must have at most 10 characters",
            "lines[2].product: must not be null",
            "lines[2].quantity: is required",
        ]
    );
    assert_eq!(
        problems(&order(), "{}"),
        ["customer: is required", "lines: is required"]
    );
    assert_eq!(problems(&order(), "[]"), [": must be an object"]);
    assert_eq!(problems(&order(), "3"), [": must be an object"]);
    assert_eq!(problems(&order(), ""), [": is required"]);
    let lines = |inner: &str| format!(r#"{{"customer":"a","lines":{inner}}}"#);
    let line = r#"{"product":"a","quantity":1}"#;
    assert_eq!(
        problems(&order(), &lines("[]")),
        ["lines: must have at least 1 item"]
    );
    assert_eq!(
        problems(&order(), &lines(&format!("[{line},{line},{line},{line}]"))),
        ["lines: must have at most 3 items"]
    );
    assert_eq!(problems(&order(), &lines("{}")), ["lines: must be a list"]);
}

#[test]
fn repeated_keys_are_refused() {
    let ty = Type::Object(vec![field("a", Type::INT, true)]);
    assert_eq!(problems(&ty, r#"{"a":1,"a":2}"#), ["a: is given twice"]);
    // Also when the second spelling hides behind an escape.
    assert_eq!(
        problems(&ty, r#"{"a":1,"\u0061":2}"#),
        ["a: is given twice"]
    );
}

#[test]
fn broken_json_is_refused() {
    let ty = Type::Object(vec![field("a", text(50), true)]);
    for json in [
        r#"{"a":"b"} x"#,
        r#"{"a":"b"}{}"#,
        r#"{"a":"b",}"#,
        r#"{"a":"b""#,
        r#"{"a":'b'}"#,
        r#"{a:"b"}"#,
        r#"{"a":"\ud800"}"#,
        "{\"a\":\"line\nbreak\"}",
        r#"{"a":NaN}"#,
        "\u{feff}{}",
        "nul",
    ] {
        let found = problems(&ty, json);
        assert_eq!(found.len(), 1, "{json}");
        assert!(found[0].starts_with(": is not valid JSON (line "), "{json}");
    }
    for bytes in [&b"{\"a\":\"\xff\"}"[..], b"{\"a\":\"\xc0\xaf\"}", b"\xff"] {
        assert!(parse_json(&ty, bytes).is_err(), "{bytes:?}");
    }
}

#[test]
fn deep_nesting_is_harmless() {
    for open in ["[", r#"{"x":"#, r#"{"customer":["#] {
        assert!(parse_json(&order(), open.repeat(200_000).as_bytes()).is_err());
    }
    let closed = format!("{}{}", "[".repeat(200_000), "]".repeat(200_000));
    assert!(parse_json(&order(), closed.as_bytes()).is_err());
}

#[test]
fn reports_are_bounded_and_never_repeat_values() {
    let many = format!(
        r#"{{"customer":"a","lines":[{}]}}"#,
        vec!["1"; 100].join(",")
    );
    assert!(problems(&order(), &many).len() <= MAX_PROBLEMS);
    let unknown: Vec<_> = (0..100).map(|n| format!(r#""k{n}":1"#)).collect();
    let found = problems(&order(), &format!("{{{}}}", unknown.join(",")));
    assert_eq!(found.len(), MAX_PROBLEMS);

    let name = "é".repeat(100);
    let json = format!(r#"{{"{name}":1,"customer":"{}"}}"#, "secret".repeat(9));
    let found = problems(&order(), &json);
    assert_eq!(
        found[0],
        format!("{}: is not a known field", "é".repeat(32))
    );
    assert!(!found.join(" ").contains("secret"));
}

#[test]
fn numbers_keep_their_kind() {
    let fits = |ty: &Type, json: &str| parse_json(ty, json.as_bytes()).ok();
    let int = Type::INT;
    assert_eq!(fits(&int, "-7"), Some(value(Value::Int(-7))));
    assert_eq!(
        fits(&int, "9223372036854775807"),
        Some(value(Value::Int(i64::MAX)))
    );
    for json in ["9223372036854775808", "1e3", "1.0", "-0.5", "\"1\"", "true"] {
        assert_eq!(fits(&int, json), None, "{json}");
    }
    let (min, max) = (0.0, f64::INFINITY);
    let float = Type::Float { min, max };
    assert_eq!(fits(&float, "2"), Some(value(Value::Float(2.0))));
    assert_eq!(fits(&float, "0.1"), Some(value(Value::Float(0.1))));
    for json in ["-0.1", "1e999", "\"1\"", "false"] {
        assert_eq!(fits(&float, json), None, "{json}");
    }
    assert_eq!(fits(&Type::Bool, "true"), Some(value(Value::Bool(true))));
    assert_eq!(fits(&Type::Bool, "1"), None);
}

#[test]
fn text_forms_are_exact() {
    let check = |ty: Type, good: &[&str], bad: &[&str]| {
        for text in good {
            let read = parse_json(&ty, format!("\"{text}\"").as_bytes());
            assert_eq!(read, Ok(value(Value::Text((*text).into()))), "{ty:?}");
        }
        for text in bad {
            let read = parse_json(&ty, format!("\"{text}\"").as_bytes());
            assert!(read.is_err(), "{ty:?} {text}");
        }
    };
    check(
        Type::Date,
        &["2026-12-20", "2024-02-29", "2000-02-29", "0001-01-01"],
        &[
            "2026-02-29",
            "1900-02-29",
            "2026-13-01",
            "2026-04-31",
            "2026-00-01",
            "2026-01-00",
            "0000-01-01",
            "2026-1-1",
            "20261220",
            "2026-12-20 ",
            "2026-12-20T00:00:00Z",
            "",
        ],
    );
    check(
        Type::DateTime,
        &[
            "2026-12-20T10:00:00Z",
            "2026-12-20T23:59:59.123456+05:30",
            "2026-12-20T10:00:00.5-23:59",
        ],
        &[
            "2026-12-20T10:00:00",
            "2026-12-20 10:00:00Z",
            "2026-12-20T24:00:00Z",
            "2026-12-20T10:60:00Z",
            "2026-12-20T10:00:60Z",
            "2026-12-20T10:00Z",
            "2026-12-20T10:00:00.Z",
            "2026-12-20T10:00:00.1234567Z",
            "2026-12-20T10:00:00+5:30",
            "2026-12-20T10:00:00+24:00",
            "2026-12-20T10:00:00z",
            "2026-12-20",
            "é026-12-20T10:00:00Z",
        ],
    );
    check(
        Type::Uuid,
        &["01234567-89ab-cdef-ABCD-0123456789ab"],
        &[
            "0123456789abcdefabcd0123456789ab",
            "{1234567-89ab-cdef-abcd-0123456789ab",
            "g1234567-89ab-cdef-abcd-0123456789ab",
        ],
    );
    check(
        Type::Decimal,
        &["0", "-0.10", "12.50", "100000000000000000000.01"],
        &[
            "",
            "-",
            ".5",
            "5.",
            "01",
            "+1",
            "1e3",
            "NaN",
            "1.2.3",
            " 1",
            "1234567890123456789012345678901234567890.1",
        ],
    );
    let choice = Type::Choice(vec![Value::Text("red".into()), Value::Text("blue".into())]);
    check(choice.clone(), &["red", "blue"], &["Red", "", "green"]);
    assert_eq!(problems(&choice, "1"), [": must be one of: red, blue"]);
}

#[test]
fn the_error_body_has_one_shape() {
    let found = parse_json(
        &order(),
        br#"{"lines":[{"product":"a","quantity":"x"}],"\"":1}"#,
    );
    let response = invalid(&found.unwrap_err());
    assert_eq!(response.status, 422);
    assert_eq!(
        response.body,
        concat!(
            r#"{"error":{"code":"E_VALIDATION","message":"the request is not valid","fields":["#,
            r#"{"in":"body","field":"lines[0].quantity","rule":"type","message":"must be a whole number"},"#,
            r#"{"in":"body","field":"\"","rule":"unknown","message":"is not a known field"},"#,
            r#"{"in":"body","field":"customer","rule":"required","message":"is required"}]}}"#
        )
    );
}

#[test]
fn each_problem_names_its_rule_and_number() {
    let rules = |ty: &Type, json: &str| -> Vec<(String, Option<String>)> {
        let found = parse_json(ty, json.as_bytes()).expect_err(json);
        found
            .iter()
            .map(|one| (one.rule.to_string(), one.limit.as_deref().map(str::to_owned)))
            .collect()
    };
    let some = |text: &str| Some(text.to_owned());
    let one = |rule: &str, limit: Option<String>| [(rule.to_owned(), limit)];
    let text = Type::Text {
        min_len: 2,
        max_len: 3,
        rule: None,
    };
    assert_eq!(rules(&text, "\"a\""), one("min_length", some("2")));
    assert_eq!(rules(&text, "\"abcd\""), one("max_length", some("3")));
    let number = Type::Int { min: 1, max: 9 };
    assert_eq!(rules(&number, "0"), one("min", some("1")));
    assert_eq!(rules(&number, "10"), one("max", some("9")));
    assert_eq!(rules(&number, "null"), one("type", None));
    assert_eq!(rules(&Type::Uuid, "\"x\""), one("uuid", None));
    // Not JSON cannot be read, which is a 400 and not a 422.
    let found = parse_json(&number, b"{").expect_err("broken");
    assert_eq!(found[0].rule, "json");
    let response = invalid(&found);
    assert_eq!(response.status, 400);
    let body = String::from_utf8_lossy(&response.body).into_owned();
    assert!(body.contains("E_BAD_REQUEST") && body.contains("line 1, column 1"), "{body}");
}

#[test]
fn a_query_reads_every_single_value_also_when_nullable() {
    let text = |t: &str| Value::Text(t.into());
    let (min, max) = (0.0, 1.0);
    for (ty, raw, expected) in [
        (Type::Bool, "true", Value::Bool(true)),
        (Type::INT, "-7", Value::Int(-7)),
        (Type::Float { min, max }, "0.5", Value::Float(0.5)),
        (Type::Choice(vec![text("a"), text("b")]), "b", text("b")),
        (
            Type::Choice(vec![Value::Int(1), Value::Int(2)]),
            "2",
            Value::Int(2),
        ),
        (Type::Date, "2026-12-20", text("2026-12-20")),
        (Type::Decimal, "2.50", text("2.50")),
        (self::text(3), "abc", text("abc")),
    ] {
        for ty in [ty.clone(), Type::Nullable(Box::new(ty))] {
            let schema = QuerySchema::new(vec![Param::new("x", ty.clone())]);
            let got = read(&schema, &format!("x={raw}"));
            assert_eq!(got, Ok(vec![expected.clone()]), "{ty:?}");
            assert!(read(&schema, "x=????").is_err(), "{ty:?}");
        }
    }
}

/// The values of a query string alone, without headers.
fn read(schema: &QuerySchema, raw: &str) -> Result<Vec<Value>, Vec<v2_schema::Problem>> {
    let values = |data| match data {
        v2_schema::Data::Value(value) => value,
        other => panic!("not one value: {other:?}"),
    };
    schema.parse(raw, &http::HeaderMap::new()).map(|all| all.into_iter().map(values).collect())
}
