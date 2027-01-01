//! What cron gave with `chrono-tz` (rules of IANA 2025b) in 2.0.0b2, kept in the
//! `.golden` files so that `jiff` gives the same times. One difference is wanted:
//! the rules are now 2026f, which changes what is to come in Cuba, Moldova, Morocco
//! and parts of Canada (15 names in `zones.golden`, the Havana lines of
//! `schedules.golden`). Those lines are what Python's `zoneinfo` gives with 2026f.
//! Times are seconds since 1970; no time library is used here. A newer set of
//! rules may change lines again: check them against a second source first.

use super::{Misfire, Overlap, Schedule, When, cron::Cron};

const S: i64 = 1_000_000;
/// 1 January of these years, 00:00 UTC.
const Y2011: i64 = 1_293_840_000;
const Y2027: i64 = 1_798_761_600;

fn cron(line: &str, zone: &str) -> Schedule {
    let when = When::Cron(Cron::parse(line, zone).expect(zone));
    Schedule { when, spec: String::new(), misfire: Misfire::Skip, overlap: Overlap::Skip, grace: 0, max_catch_up: 1 }
}

/// The fire times after `from`, up to `until`, as one number (FNV-1a) and their count.
fn walk(schedule: &Schedule, from: i64, until: i64) -> (u64, usize) {
    let (mut at, mut hash, mut count) = (from * S, 0xcbf2_9ce4_8422_2325_u64, 0);
    while let Some(next) = schedule.next_after(at).filter(|next| *next <= until * S) {
        assert!(next > at, "time goes forward");
        for byte in (next / S).to_le_bytes() {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
        (at, count) = (next, count + 1);
    }
    (hash, count)
}

const LINES: [&str; 8] = [
    "30 2 * * *",
    "0,15,30,45 1-3 * * *",
    "0 * * * *",
    "0 0 * * *",
    "45 1 * * sun",
    "0 0 29 2 *",
    "15 2 1,31 * *",
    "0 12 13 * fri",
];
const ZONES: [&str; 8] = [
    "UTC",
    "Europe/Berlin",
    "America/New_York",
    "Australia/Lord_Howe",
    "America/Santiago",
    "America/Havana",
    "Asia/Kolkata",
    "Pacific/Apia",
];

/// Two months that hold each change of the clock, then five years, per zone and line.
fn fixed_schedules() -> String {
    let mut out = String::new();
    for zone in ZONES {
        for line in LINES {
            let schedule = cron(line, zone);
            let (hash, count) = walk(&schedule, Y2027, Y2027 + 1827 * 86_400);
            let (old, _) = walk(&schedule, Y2011 + 340 * 86_400, Y2011 + 400 * 86_400);
            out.push_str(&format!("{zone}|{line}|{count}|{hash:016x}|{old:016x}\n"));
        }
    }
    out
}

/// Every zone name of `names`, with the times of a night and a noon line in 2027 and 2028.
fn every_zone<'a>(names: impl Iterator<Item = &'a str>) -> String {
    let mut out = String::new();
    for name in names {
        let night = walk(&cron("30 2 * * *", name), Y2027, Y2027 + 731 * 86_400).0;
        let noon = walk(&cron("0 12 * * *", name), Y2027, Y2027 + 731 * 86_400).0;
        out.push_str(&format!("{name}|{night:016x}|{noon:016x}\n"));
    }
    out
}

#[test]
fn fixed_schedules_give_the_times_they_gave() {
    assert_eq!(fixed_schedules(), include_str!("schedules.golden").replace('\r', ""));
}

#[test]
fn every_zone_name_is_still_known_and_keeps_its_clock() {
    let kept = include_str!("zones.golden").replace('\r', "");
    let names = kept.lines().filter_map(|line| line.split('|').next());
    let found = every_zone(names);
    let changed: Vec<&str> = found.lines().zip(kept.lines()).filter(|(now, then)| now != then).map(|(now, _)| now).collect();
    assert!(changed.is_empty(), "{} zones differ: {changed:?}", changed.len());
}

/// The clock changes of 2027 that a person can read.
fn changes() -> String {
    let after = |zone: &str, line: &str, now: i64| cron(line, zone).next_after(now * S).expect("a time") / S;
    let mut out = String::new();
    // The day before each change of 2027 in these zones, 00:00 UTC.
    for (zone, day) in [
        ("Europe/Berlin", 85),
        ("Europe/Berlin", 302),
        ("America/New_York", 71),
        ("America/New_York", 309),
        ("Australia/Lord_Howe", 91),
        ("Australia/Lord_Howe", 273),
    ] {
        let mut at = Y2027 + day * 86_400;
        out.push_str(zone);
        for _ in 0..24 {
            at = after(zone, "0,15,30,45 1,2 * * *", at);
            out.push_str(&format!(" {}", at - Y2027));
        }
        out.push('\n');
    }
    out
}

#[test]
fn the_changes_of_the_clock_in_2027() {
    assert_eq!(changes(), include_str!("changes.golden").replace('\r', ""));
}

#[test]
fn a_leap_day_waits_for_its_year() {
    let next = cron("0 0 29 2 *", "UTC").next_after(Y2027 * S).expect("a time");
    // 29 February 2028.
    assert_eq!(next / S, 1_835_395_200);
}

#[test]
fn a_zone_that_does_not_exist_is_refused() {
    for name in ["Nowhere", "Europe/Atlantis", "europe/berlin", "EUROPE/BERLIN", "Europe/Berlin ", "", "+01:00", "CEST"] {
        assert!(Cron::parse("0 0 * * *", name).is_err(), "{name:?}");
    }
}
