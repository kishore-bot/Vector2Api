use std::path::Path;

use crate::args::{self, Args};
use crate::{json, report, sampler, samples, target};

const SAMPLES: &str = r#"{"type":"meta","v":0,"run_id":"a","sample_interval_usec":1000,"mode":"cpu"}
{"type":"string_table","v":0,"run_id":"a","strings":[{"str_id":0,"value":"/app/features/orders/unit.py"},{"str_id":1,"value":"total\u001b[2J"}]}
{"type":"frame_table","v":0,"run_id":"a","frames":[{"frame_id":0,"path_str_id":0,"func_str_id":1,"line":7,"col":1},{"frame_id":1,"path_str_id":0,"func_str_id":1,"line":7,"col":9}]}
{"type":"agg","v":0,"run_id":"a","kind":"frame","scope":"final","samples_total":10,"entries":[{"frame_id":0,"self":3,"cumulative":4},{"frame_id":1,"self":2,"cumulative":5}]}
{"type":"something_new","v":0,"run_id":"a"}
{"type":"end","v":0,"run_id":"a","samples_total":10}
"#;

fn words(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_owned).collect()
}

#[test]
fn every_run_has_a_limit_of_time() {
    assert_eq!(
        args::parse(&[]).unwrap(),
        Some(Args {
            pid: None,
            seconds: 10,
            rate: 1000,
            json: false
        })
    );
    assert_eq!(
        args::parse(&words("--pid=7 --seconds 60")).unwrap().unwrap().seconds,
        60
    );
    for wrong in [
        "--seconds 0",
        "--seconds 61",
        "--rate 0",
        "--pid -1",
        "--what 1",
        "--pid",
    ] {
        assert!(args::parse(&words(wrong)).is_err(), "{wrong}");
    }
    let sent = sampler::words(7, 5, 100, Path::new("/x"));
    assert!(sent.windows(2).any(|two| two == ["-d", "5"]) && sent.last().is_some_and(|last| last == "7"));
}

#[test]
fn the_report_has_the_functions_and_says_what_is_not_there() {
    let found = samples::read(SAMPLES.as_bytes()).unwrap();
    assert_eq!((found.total, found.functions.len()), (10, 1));
    assert_eq!((found.functions[0].own, found.functions[0].total), (5, 9));
    let text = report::text(&found, 7, 5, 100, Path::new("/app"));
    assert!(
        text.contains("total[2J (features/orders/unit.py:7)") && !text.contains('\x1b'),
        "{text}"
    );
    assert!(text.contains(report::NOT_THERE));
}

#[test]
fn the_lines_of_one_function_are_one_row() {
    let two = SAMPLES.replace(
        r#""func_str_id":1,"line":7,"col":9"#,
        r#""func_str_id":1,"line":9,"col":9"#,
    );
    let found = samples::read(two.as_bytes()).unwrap();
    assert_eq!(found.functions.len(), 1);
    // Line 7 has more samples in itself (3 against 2).
    assert_eq!(
        (
            found.functions[0].line,
            found.functions[0].own,
            found.functions[0].total
        ),
        (7, 5, 9)
    );
}

#[test]
fn a_line_that_the_sampler_does_not_know_costs_nothing() {
    let one = SAMPLES.replacen(r#""line":7"#, r#""line":-1"#, 1);
    let found = samples::read(one.as_bytes()).unwrap();
    // The known line is shown, also when the other has more samples.
    assert_eq!((found.functions.len(), found.functions[0].line, found.functions[0].own), (1, 7, 5));
    let none = SAMPLES.replace(r#""line":7"#, r#""line":-1"#);
    assert_eq!(samples::read(none.as_bytes()).unwrap().functions[0].line, 0);
}

#[test]
fn a_cut_or_newer_file_is_refused() {
    let cut = &SAMPLES[..SAMPLES.find("{\"type\":\"end\"").unwrap()];
    assert!(samples::read(cut.as_bytes()).unwrap_err().contains("no end"));
    assert!(
        samples::read(&b"{\"type\":\"meta\",\"v\":1}\n"[..])
            .unwrap_err()
            .contains("version 1")
    );
}

#[test]
fn one_worker_is_taken_and_of_several_one_is_chosen() {
    assert_eq!(target::pid_of("worker-41.json"), Some(41));
    assert_eq!(target::pid_of("worker-41.json.new"), None);
    assert_eq!(target::pick(None, &[41]), Ok(41));
    assert_eq!(target::pick(Some(5), &[41, 42]), Ok(5));
    assert!(target::pick(None, &[41, 42]).unwrap_err().contains("--pid 41 or 42"));
    assert!(target::pick(None, &[]).is_err());
}

#[test]
fn a_file_of_a_gone_worker_is_not_taken() {
    assert!(target::fresh(br#"{"written_ms":10000,"pid":1}"#, 15_000));
    assert!(!target::fresh(br#"{"written_ms":10000}"#, 15_001));
    assert!(!target::fresh(b"{", 0));
}

#[test]
fn the_json_has_the_app_first_and_marks_libraries() {
    let text = SAMPLES
        .replace("/app/features/orders/unit.py", "/app/.venv/lib/site-packages/x.py")
        .replace(r#""path_str_id":0,"func_str_id":1,"line":7,"col":9"#, r#""path_str_id":2,"func_str_id":1,"line":3,"col":9"#)
        .replace(r#"total\u001b[2J"}"#, r#"total"},{"str_id":2,"value":"/app/unit.py"}"#);
    let line = json::line(&samples::read(text.as_bytes()).unwrap(), Path::new("/app"));
    let value: serde_json::Value = serde_json::from_str(&line).unwrap();
    let found = &value["slow"]["functions"];
    assert_eq!((found[0]["file"].as_str(), found[0]["library"].as_bool()), (Some("unit.py"), Some(false)), "{line}");
    assert_eq!((found[1]["library"].as_bool(), value["slow"]["samples"].as_u64()), (Some(true), Some(10)));
}
