use super::fixtures::config;

#[test]
fn reads_the_lists_and_lowers_the_origins() {
    let found = config(&[
        ("folder", "/app"),
        ("flavor", "dev"),
        ("path", "/mcp"),
        ("tools", r#"["Orders.get"]"#),
        ("origins", r#"["https://App.example.com"]"#),
    ])
    .expect("valid");
    assert_eq!(found.tools, ["Orders.get"]);
    assert_eq!(found.origins, ["https://app.example.com"]);
}

#[test]
fn every_wrong_setting_stops_the_app() {
    let tools = ("tools", r#"["Orders.get"]"#);
    let wrong: &[&[(&str, &str)]] = &[
        &[],
        &[("tools", "[]")],
        &[("tools", "Orders.get")],
        &[("tools", r#"["orders"]"#)],
        &[("tools", r#"["Orders.get", "Orders.get"]"#)],
        &[tools, ("writes", r#"["Orders.get"]"#)],
        &[tools, ("path", "/agent")],
        &[tools, ("nothing", "x")],
        &[tools, ("origins", r#"["https://a.example/"]"#)],
        &[tools, ("origins", r#"["http://a.example"]"#)],
        &[tools, ("permission", "two words")],
        &[tools, ("resource", "https://a.example/other")],
        &[tools, ("authorization_servers", r#"["https://id.example"]"#)],
        &[tools, ("max_answer", "large")],
    ];
    for pairs in wrong {
        assert!(config(pairs).is_err(), "{pairs:?}");
    }
    assert!(
        config(&[
            tools,
            ("resource", "http://127.0.0.1:8000/mcp"),
            ("authorization_servers", r#"["https://id.example/t"]"#),
        ])
        .is_ok()
    );
}
