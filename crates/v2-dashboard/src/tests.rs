use super::*;

const SAMPLE: &str = r#"{
    "runtime": ["CPU 7%", "Memory 128 MiB", "p99 8 ms", "Queue 0"],
    "rates": [1000, 2000, 3750],
    "traces": [
        {"label": "GET /orders", "lines": ["request", "└─ handler", "   └─ db.query"]},
        {"label": "GET /status", "lines": ["health", "└─ response"]}
    ],
    "deps": ["Orders → Inventory"],
    "database": ["Pool open 3 / 8"],
    "security": ["SQL guard refusals 2"],
    "notice": ["Development worker"]
}"#;

#[test]
fn snapshot_renders_all_five_views() -> io::Result<()> {
    let expected = [
        ["CPU 7%", "Requests/s · 3.750", "Queue 0"],
        ["GET /orders", "└─ handler", "└─ db.query"],
        ["Dependencies", "Orders → Inventory", "q quit"],
        ["Database", "Pool open 3 / 8", "q quit"],
        ["Security", "SQL guard refusals 2", "q quit"],
    ];
    for (view, phrases) in expected.into_iter().enumerate() {
        let screen = snapshot(SAMPLE, view, 100, 18)?;
        for phrase in phrases {
            assert!(screen.contains(phrase), "view {view}: {phrase}\n{screen}");
        }
        assert!(screen.contains("Development worker"));
        assert_eq!(screen.lines().count(), 18);
    }
    assert_eq!(snapshot(SAMPLE, 1, 10, 1)?, "Executions\n");
    let compact = snapshot(SAMPLE, 1, 38, 10)?;
    assert!(compact.contains("Pulse / Executions"));
    assert!(compact.contains("GET /orders"));
    assert_eq!(snapshot("{}", 3, u16::MAX, u16::MAX)?.lines().count(), 100);
    Ok(())
}

#[test]
fn snapshot_handles_malformed_and_untrusted_input() -> io::Result<()> {
    assert_eq!(
        snapshot("invalid", 0, 80, 24).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    assert_eq!(
        snapshot("{}", 5, 80, 24).unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );
    assert_eq!(
        snapshot(&" ".repeat(MAX_PAYLOAD + 1), 0, 80, 24)
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData
    );
    let screen = snapshot(r#"{"security":["A\u001b[2JB\nC\u202eD"]}"#, 4, 50, 10)?;
    assert!(screen.contains("A [2JB C D"));
    assert!(!screen.chars().any(|ch| ch.is_control() && ch != '\n'));
    let rates = snapshot(r#"{"rates":[18446744073709551615]}"#, 0, 90, 15)?;
    assert!(rates.contains("Requests/s"));
    Ok(())
}

#[test]
fn run_rejects_an_invalid_view_before_touching_the_terminal() {
    let result = run(|| panic!("invalid view should fail before fetching"), 5);
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidInput);
}

#[test]
fn keyboard_selects_a_trace_scrolls_and_quits() -> io::Result<()> {
    let mut dashboard = Dashboard::new(0)?;
    dashboard.replace(decode(SAMPLE)?);
    let press = |key| KeyEvent::new(key, KeyModifiers::NONE);
    assert!(dashboard.handle_key(press(KeyCode::Char('2'))));
    assert!(dashboard.handle_key(press(KeyCode::Down)));
    assert_eq!(dashboard.current_rows()[0], "health");
    assert!(dashboard.handle_key(press(KeyCode::PageDown)));
    assert_eq!(dashboard.offset, 1);
    let mut reordered = decode(SAMPLE)?;
    reordered.traces.reverse();
    dashboard.replace(reordered);
    assert_eq!(dashboard.selected, 0);
    assert_eq!(dashboard.current_rows()[0], "health");
    assert!(dashboard.handle_key(press(KeyCode::Char('5'))));
    assert_eq!(dashboard.current_rows(), ["SQL guard refusals 2"]);
    assert_eq!(dashboard.offset, 0);
    assert!(!dashboard.handle_key(press(KeyCode::Esc)));
    assert!(!dashboard.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)));
    Ok(())
}
