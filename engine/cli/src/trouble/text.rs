//! The report as Markdown, for a person and for GitHub.

use v2_core::stamp::rfc3339;
use v2_faults::{Seen, Whose};

use super::Facts;
use super::speed::Speed;

fn millis(value: Option<f64>) -> String {
    value.map_or_else(|| "-".into(), |value| format!("{value:.1} ms"))
}

fn day(seconds: u64) -> String {
    rfc3339(seconds as f64).chars().take(16).collect::<String>().replace('T', " ")
}

fn fault(out: &mut Vec<String>, one: &Seen) {
    let whose = if one.fault.whose == Whose::Module { "in a module" } else { "in the engine" };
    out.push(format!("- **{}** {whose}, {} times, {} to {} UTC, version {}", one.fault.kind, one.count, day(one.first), day(one.last), one.fault.version));
    out.extend(one.fault.places.iter().map(|place| format!("  - `{place}`")));
}

fn speed(out: &mut Vec<String>, speed: &Speed) {
    let mut line = format!("{} requests, {} answers with 5xx, {:.0} a second now, {} workers", speed.requests, speed.errors, speed.per_second, speed.workers);
    if let Some(running) = speed.in_flight {
        line += &format!(", {running} running");
    }
    if let Some(memory) = speed.memory_mib {
        line += &format!(", {memory} MiB");
    }
    if let Some(cpu) = speed.cpu_percent {
        line += &format!(", processor {cpu:.0} % (100 is one core)");
    }
    out.push(line);
    match (speed.halves, speed.slower()) {
        (Some([old, new]), slower) => {
            let word = slower.map_or("No loss of speed".into(), |times| format!("**{times:.1} times slower**"));
            out.push(format!(
                "\n{word} in the last ten minutes: p95 {:.1} ms at {:.0} a second, then {:.1} ms at {:.0} a second.",
                old.0, old.1, new.0, new.1
            ));
        }
        (None, _) => out.push("\nToo few requests to say whether it got slower.".into()),
    }
    if !speed.routes.is_empty() {
        out.push("\n| Slowest routes | Requests | 5xx | p50 | p95 |\n| --- | --- | --- | --- | --- |".into());
        let rows = speed.routes.iter().enumerate();
        out.extend(rows.map(|(at, one)| format!("| {} no. {} | {} | {} | {} | {} |", one.method, at + 1, one.requests, one.errors, millis(one.p50), millis(one.p95))));
    }
}

pub(super) fn report(facts: &Facts) -> String {
    let mut out = vec![
        "## Report of Vector2API\n".to_owned(),
        "What happened, and what did you do before it? (please write it here)\n".into(),
        "### Where it runs\n".into(),
        format!("- vector2api {}, Python {}, {}, {} processors, flavor {}", facts.engine, facts.python, facts.system, facts.processors, facts.flavor),
        format!("- modules: {}", if facts.modules.is_empty() { "none".into() } else { facts.modules.join(", ") }),
    ];
    if !facts.settings.is_empty() {
        out.push(format!("- {}", facts.settings.join(", ")));
    }
    out.push("\n### Failures\n".into());
    let ours = |one: &&Seen| matches!(one.fault.whose, Whose::Engine | Whose::Module);
    let own: u64 = facts.faults.iter().filter(|one| !ours(one)).map(|one| one.count).sum();
    let mut any = false;
    for one in facts.faults.iter().filter(ours).take(20) {
        any = true;
        fault(&mut out, one);
    }
    if !any {
        out.push("None of the engine or its modules was kept.".into());
    }
    if own > 0 {
        out.push(format!("\nOf the app itself or another library: {own}."));
    }
    out.push("\n### Speed\n".into());
    match &facts.speed {
        Ok(found) => speed(&mut out, found),
        Err(why) => out.push(format!("{why}.")),
    }
    out.push(String::new());
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use v2_faults::{Fault, Seen, Whose};

    use super::super::{Facts, speed};
    use super::report;

    #[test]
    fn it_says_what_failed_how_often_and_how_slow() {
        let seen = |kind: &str, whose, count| Seen {
            fault: Fault { kind: kind.into(), whose, places: vec!["vector2/jobs/run.py:41 start".into()], version: "2.0".into() },
            count, first: 1_767_000_000, last: 1_767_000_060,
        };
        let slot = |p95: f64| json!({"requests": 200, "p95_ms": p95});
        let facts = Facts {
            engine: "2.0".into(), python: "3.15.3".into(), system: "linux x86_64".into(), processors: 8, flavor: "dev".into(),
            settings: vec!["event loop = uvloop".into()], modules: vec!["db".into(), "and 1 of the app".into()],
            faults: vec![seen("TypeError", Whose::Engine, 3), seen("KeyError", Whose::App, 9)],
            speed: Ok(speed::of(&json!({"workers": 1, "routes": [{"method": "GET", "requests": 400, "p95_ms": 9.0}], "series": [slot(2.0), slot(8.0)]}))),
        };
        let text = report(&facts);
        for word in ["**TypeError** in the engine, 3 times", "`vector2/jobs/run.py:41 start`", "library: 9.", "**4.0 times slower**", "| GET no. 1 | 400 |", "modules: db, and 1 of the app"] {
            assert!(text.contains(word), "{word}: {text}");
        }
        assert!(!text.contains("KeyError"), "an error of the app is only counted: {text}");
        let none = report(&Facts { faults: Vec::new(), speed: Err("not measured".into()), ..facts });
        assert!(none.contains("None of the engine") && none.contains("not measured."), "{none}");
    }
}
