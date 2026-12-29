use std::time::{Duration, Instant};

use crate::draw::{self, Size};
use crate::model::{MOST_RECENT, Model};
use crate::read::{self, Line};
use crate::screen::{NotSent, Writer, frame};
use crate::{args, clean, source};

const SECOND: &str = r#"{"format":1,"second":{"workers":2,"requests":12,"errors":1,"per_second":11.5,"in_flight":3,"memory_bytes":104857600,"p50_ms":1.0,"p95_ms":4.5,"p99_ms":9.0,"lost":0,"missed":2}}"#;
const REQUEST: &str = r#"{"format":1,"request":{"method":"GET","route":"/orders","status":500,"time_ms":3.1,"outcome":"completed","slow":true}}"#;
const REPORT: &str = "hello from the app\n{\"format\":1,\"app\":\"shop\",\"routes\":[{\"method\":\"GET\",\"route\":\"/fast\",\"requests\":9,\"p95_ms\":1.0},{\"method\":\"GET\",\"route\":\"/slow\",\"requests\":1,\"p95_ms\":90.0},{\"method\":\"GET\",\"route\":\"/new\",\"requests\":0}]}\n";

fn size(color: bool) -> Size {
    Size {
        width: 80,
        height: 40,
        color,
    }
}

fn filled(now: Instant) -> Model {
    let mut model = Model::default();
    model.take(read::line(SECOND), now);
    model.take(read::line(REQUEST), now);
    model.routes(read::report(REPORT), now);
    model
}

#[test]
fn a_screen_fits_in_80_columns_and_has_no_codes_without_color() {
    let now = Instant::now();
    let mut model = filled(now);
    model.take(read::line(&format!("app says {}", "x".repeat(500))), now);
    let lines = draw::screen(&model, size(false), now);
    assert!(
        lines.iter().all(|line| line.len() <= 80 && !line.contains('\x1b')),
        "{lines:?}"
    );
    assert!(lines.iter().any(|line| line.ends_with("p99 ms")), "{lines:?}");
    let text = lines.join("\n");
    for part in [
        "shop",
        "11.5 requests/s",
        "in flight 3",
        "memory 100 MB",
        "/orders",
        "not there (pulse",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert!(text.find("/slow") < text.find("/fast") && text.find("/fast") < text.find("/new"));
    assert!(
        draw::screen(&model, size(true), now)
            .iter()
            .any(|line| line.contains("\x1b[31m"))
    );
}

#[test]
fn no_worker_and_no_line_are_not_shown_as_zeros() {
    let now = Instant::now();
    let mut model = Model::default();
    assert!(draw::screen(&model, size(false), now).join("\n").contains("waiting"));
    model.take(read::line(r#"{"format":1,"second":{"requests":0,"workers":0}}"#), now);
    let text = draw::screen(&model, size(false), now).join("\n");
    assert!(
        text.contains("no running app found") && !text.contains("requests/s"),
        "{text}"
    );
    let later = draw::screen(&filled(now), size(false), now + Duration::from_secs(9)).join("\n");
    assert!(later.contains("STALE: no numbers for 9 s"), "{later}");
}

#[test]
fn text_of_the_app_cannot_steer_the_terminal() {
    assert_eq!(clean::text("\x1b[2J/a\x07\u{9b}b\u{202e}c\té"), "/abc ?");
    assert!(clean::text(&"a".repeat(9000)).len() <= 512);
    let Line::Other(found) = read::line("\x1b]0;title\x07") else {
        panic!("not ours");
    };
    assert!(!found.contains('\x1b') && !found.contains('\x07'));
}

#[test]
fn a_newer_format_and_an_error_text_are_said() {
    assert!(matches!(read::line(r#"{"format":2,"other":1}"#), Line::Newer(2)));
    assert!(
        read::report("No running app found here.\n")
            .unwrap_err()
            .contains("No running app")
    );
    assert!(read::report("").unwrap_err().contains("no answer"));
}

#[test]
fn what_is_kept_has_a_limit() {
    let mut model = Model::default();
    for _ in 0..MOST_RECENT * 2 {
        model.take(read::line(REQUEST), Instant::now());
        model.say("x".to_owned());
    }
    assert_eq!(model.recent.len(), MOST_RECENT);
    assert!(model.said.len() <= 5 && model.other == 200);
    assert_eq!(draw::chart([0.0, 5.0, 10.0].into_iter(), 2), "=#");
    assert_eq!(
        frame(&["a".to_owned(), "b".to_owned()]),
        "\x1b[Ha\x1b[K\r\nb\x1b[K\x1b[J"
    );
}

#[test]
fn a_full_queue_drops_and_does_not_wait() {
    let writer = Writer::start(false, 0);
    let outcomes: Vec<_> = (0..100).map(|_| writer.send(String::new())).collect();
    assert!(outcomes.iter().any(|one| matches!(one, Err(NotSent::Dropped))));
}

#[test]
fn a_long_line_is_cut_and_the_next_one_is_whole() {
    let text = format!("{}\nnext\n", "a".repeat(read::MOST_LINE * 2 + 5));
    let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
    runtime.block_on(async {
        let mut input = text.as_bytes();
        assert_eq!(source::line(&mut input).await.unwrap().len(), read::MOST_LINE);
        assert_eq!(source::line(&mut input).await.as_deref(), Some("next"));
        assert_eq!(source::line(&mut input).await, None);
    });
}

#[test]
fn the_words_of_the_command_line() {
    let words = |text: &str| text.split(' ').map(str::to_owned).collect::<Vec<_>>();
    let found = args::parse(&words("--app=shop.py --flavor uat --routes-every 1"))
        .unwrap()
        .unwrap();
    assert_eq!(found.app.target.as_deref(), Some("shop.py"));
    assert_eq!(found.app.flavor.as_deref(), Some("uat"));
    assert_eq!(found.routes_every, Some(Duration::from_secs(5)));
    assert!(
        args::parse(&words("--routes-every 0"))
            .unwrap()
            .unwrap()
            .routes_every
            .is_none()
    );
    assert!(args::parse(&words("--help")).unwrap().is_none());
    assert!(args::parse(&words("--what")).is_err());
}
