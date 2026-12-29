//! The run against small stand-ins for the process of the app, which block, end,
//! or print other things.

#![cfg(unix)]

use std::process::{Command, Stdio};
use std::time::Duration;

use v2_testing::judge::Kind;
use v2_testing::runner::{Limits, Options, Repeat, Report, parse, run};

/// Lists the routes 0 to 4, then answers by the number of the route.
const APP: &str = r#"
echo 'a line of the app'
printf '%s\n' "$READY"
while read -r line; do
  case "$line" in
    *'"permissions":null'*) echo '{"status":401,"body":""}' ;;
    *'"number":0'*) echo '{"status":200,"body":"1"}' ;;
    *'"number":1'*) echo '{"status":500,"body":"{\"code\":\"E_INTERNAL\"}"}' ;;
    *'"number":2'*) exec sleep 30 ;;
    *'"number":3'*) exit 9 ;;
    *'"number":4'*) echo '{"status":200,"body":"\"text\""}' ;;
  esac
done
"#;

fn ready() -> String {
    let routes: Vec<String> = ["ok", "boom", "slow", "gone", "odd"]
        .iter()
        .enumerate()
        .map(|(number, name)| {
            format!(
                r#"{{"number":{number},"name":"Unit.{name}","method":"GET","path":"/{name}","stream":false,"public":false,"allow":"x:read","input":"{{\"type\":\"object\",\"properties\":{{}}}}","output":"{{\"type\":\"integer\"}}"}}"#
            )
        })
        .collect();
    format!(r#"{{"ready":{{"files":[],"routes":[{}],"sessions":["Chat.talk"]}}}}"#, routes.join(","))
}

fn fuzzed(options: &Options) -> Result<Report, String> {
    let limits = Limits { answer: Duration::from_millis(500), start: Duration::from_secs(10) };
    run(options, limits, &|_| {
        let mut command = Command::new("sh");
        command.arg("-c").arg(APP).env("READY", ready()).stderr(Stdio::null());
        command
    })
}

#[test]
fn each_kind_of_finding_is_reported_once_and_the_right_route_is_not() {
    let options = Options { cases: 3, ..Options::default() };
    let report = fuzzed(&options).expect("a run");
    let found: Vec<(&str, &str)> = report.findings.iter().map(|one| (one.route.as_str(), one.kind.word())).collect();
    assert_eq!(
        found,
        [
            ("GET /boom", "server error"),
            ("GET /slow", "no answer in time"),
            ("GET /gone", "crash"),
            ("GET /odd", "answer does not fit its type"),
        ]
    );
    assert!(report.findings.iter().all(|one| one.repeat == Repeat::Alone));
    assert_eq!((report.tried, report.exit()), (5, 1));
    let text = report.written(&options).to_string();
    assert!(text.contains("vector2 test --fuzz --app app.py --seed 0 --route 'GET /boom' --case 0"), "{text}");
    assert!(text.contains("Chat.talk: a session"), "{text}");
}

#[test]
fn one_right_route_ends_with_0_and_a_route_that_is_not_there_is_refused() {
    let options = Options { route: Some("Unit.ok".to_owned()), cases: 2, ..Options::default() };
    let report = fuzzed(&options).expect("a run");
    assert_eq!((report.exit(), report.calls, report.findings.len()), (0, 3, 0));
    let options = Options { route: Some("GET /none".to_owned()), ..Options::default() };
    assert!(fuzzed(&options).is_err());
}

#[test]
fn an_app_that_refuses_to_start_says_why() {
    let limits = Limits { answer: Duration::from_secs(1), start: Duration::from_secs(10) };
    let error = run(&Options::default(), limits, &|_| {
        let mut command = Command::new("sh");
        command.arg("-c").arg(r#"echo '{"fail":"app.db is there already"}'"#);
        command
    });
    assert_eq!(error.expect_err("refused"), "app.db is there already");
}

#[test]
fn an_open_route_is_one_that_answers_without_a_caller() {
    let limits = Limits { answer: Duration::from_secs(1), start: Duration::from_secs(10) };
    let options = Options { route: Some("GET /ok".to_owned()), cases: 1, ..Options::default() };
    let report = run(&options, limits, &|_| {
        let mut command = Command::new("sh");
        let open = APP.replace(r#"echo '{"status":401,"body":""}'"#, r#"echo '{"status":200,"body":"1"}'"#);
        command.arg("-c").arg(open).env("READY", ready());
        command
    })
    .expect("a run");
    assert_eq!(report.findings.len(), 1);
    assert_eq!(report.findings[0].kind, Kind::Open(200));
}

#[test]
fn the_words_of_the_command_are_checked() {
    let words = |text: &str| text.split(' ').map(str::to_owned).collect::<Vec<_>>();
    let options = parse(&words("--fuzz --seconds 5 --cases 7 --seed 3 --app a.py:web")).expect("valid");
    assert_eq!((options.time.as_secs(), options.cases, options.seed, options.app.as_str()), (5, 7, 3, "a.py:web"));
    for wrong in ["--fuzz --flavor uat", "--fuzz --case 1", "--fuzz --seed x", "--fuzz --url http://x", "--fuzz --seed"] {
        assert!(parse(&words(wrong)).is_err(), "{wrong}");
    }
}

/// Route 0 leaves something behind, and route 1 breaks on it.
const STATE: &str = r#"
printf '%s\n' "$READY"
made=
while read -r line; do
  case "$line" in
    *'"permissions":null'*) echo '{"status":401,"body":""}' ;;
    *'"number":0'*) made=1; echo '{"status":200,"body":"1"}' ;;
    *) if [ -n "$made" ]; then echo '{"status":500,"body":""}'; else echo '{"status":404,"body":""}'; fi ;;
  esac
done
"#;

#[test]
fn a_finding_that_needs_another_route_is_repeated_by_the_whole_run() {
    let limits = Limits { answer: Duration::from_secs(1), start: Duration::from_secs(10) };
    let options = Options { cases: 1, seed: 4, ..Options::default() };
    let report = run(&options, limits, &|_| {
        let mut command = Command::new("sh");
        command.arg("-c").arg(STATE).env("READY", ready());
        command
    })
    .expect("a run");
    let first = &report.findings[0];
    assert_eq!((first.route.as_str(), first.repeat), ("GET /boom", Repeat::Run));
    let text = report.written(&options).to_string();
    assert!(text.contains("repeat: vector2 test --fuzz --app app.py --seed 4 --cases 1 --seconds 60\n"), "{text}");
}

#[test]
fn what_was_found_is_reported_also_when_the_app_cannot_start_again() {
    let limits = Limits { answer: Duration::from_secs(1), start: Duration::from_secs(10) };
    let report = run(&Options { cases: 1, ..Options::default() }, limits, &|new| {
        let mut command = Command::new("sh");
        let script = if new { APP } else { r#"echo '{"fail":"no"}'"# };
        command.arg("-c").arg(script).env("READY", ready()).stderr(Stdio::null());
        command
    })
    .expect("a report");
    assert_eq!(report.exit(), 1);
    assert!(report.findings.iter().all(|one| one.repeat == Repeat::Unchecked));
    assert!(report.left_out.iter().any(|one| one.contains("GET /odd")), "{:?}", report.left_out);
}
