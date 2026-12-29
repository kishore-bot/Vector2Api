//! Every answer of door 3, and what it does to the row.

use v2_sdk::Error;

use super::{NotTaken, Rules, judge, pause};
use crate::run::port::{Claimed, End};

const RULES: Rules = Rules { lease: 60, retry_base: 2, retry_max: 100 };

fn job() -> Claimed {
    Claimed {
        id: "1".into(),
        name: "A.a".into(),
        tenant: "acme".into(),
        user: String::new(),
        permissions: Vec::new(),
        limited: false,
        input: b"{}".to_vec(),
        attempt: 1,
        tries: 3,
        left: 2,
    }
}

fn ran(status: i64, body: &str) -> Result<(i64, Vec<u8>), Error> {
    Ok((status, body.as_bytes().to_vec()))
}

#[test]
fn a_result_is_done() {
    assert_eq!(judge(ran(200, "null"), &job(), RULES).end, End::Done);
}

#[test]
fn both_error_forms_give_the_class_and_the_text() {
    let plain = r#"{"error":{"code":"ValueError","message":"the work failed"}}"#;
    let problem = r#"{"type":"about:blank","status":500,"code":"ValueError","detail":"the work failed"}"#;
    for body in [plain, problem] {
        let End::Again { back: false, error: Some((class, text)), .. } = judge(ran(500, body), &job(), RULES).end
        else {
            panic!("a try");
        };
        assert_eq!((class.as_str(), text.as_str()), ("ValueError", "the work failed"));
    }
    let mut last = job();
    last.left = 0;
    assert!(matches!(judge(ran(500, plain), &last, RULES).end, End::Dead { .. }));
}

#[test]
fn a_database_that_is_down_costs_no_try_but_not_for_ever() {
    let body = r#"{"error":{"code":"E_DATABASE_DOWN","message":"no"}}"#;
    assert!(matches!(judge(ran(503, body), &job(), RULES).end, End::Again { back: true, .. }));
    let mut often = job();
    often.attempt = 40;
    assert!(matches!(judge(ran(503, body), &often, RULES).end, End::Again { back: false, .. }));
}

#[test]
fn refusals() {
    let refused = |code| judge(Err(Error::refused(code, "text")), &job(), RULES);
    for (code, why) in [("E_UNAVAILABLE", NotTaken::Full), ("E_ROLES_UNREAD", NotTaken::Roles)] {
        let held = refused(code);
        assert_eq!(held.held, Some(why), "{code}");
        assert!(matches!(held.end, End::Again { back: true, unran: true, error: None, .. }), "{code}");
    }
    assert!(matches!(refused("E_CANCELLED").end, End::Again { back: true, unran: false, .. }));
    let unfit = refused("E_VALIDATION").end;
    assert_eq!(unfit, End::Dead { class: "E_VALIDATION".into(), text: "text".into() });
    assert!(matches!(refused("E_FORBIDDEN").end, End::Dead { .. }));
}

#[test]
fn pauses_double_up_to_the_limit() {
    assert_eq!(pause(RULES, 1, 1.0), 2);
    assert_eq!(pause(RULES, 3, 1.0), 8);
    assert_eq!(pause(RULES, 40, 1.0), 100);
    assert_eq!(pause(RULES, 3, 0.0), 6);
}
