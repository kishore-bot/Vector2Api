//! Two stores on one server are two machines. Needs VECTOR2_TEST_VALKEY.

use super::*;
use v2_security::local_rates;
use v2_valkey::Settings;

fn machine(address: &str, prefix: &str) -> RedisRates {
    let pairs = [("kind", "redis".to_owned()), ("url", format!("redis://{address}")), ("prefix", prefix.to_owned())];
    let pairs: Vec<(String, String)> = pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect();
    let settings = Settings::from_pairs(&pairs).expect("settings");
    let link = settings.link(Arc::new(|line| eprintln!("{line}"))).expect("link");
    RedisRates::new(link, prefix.to_owned(), local_rates())
}

/// Whether the request passes, and whether the server was asked.
async fn one(machine: &RedisRates, rate: RouteRate) -> (bool, bool) {
    match machine.ask([9; 32], rate) {
        Ok(None) => (true, false),
        Ok(Some(check)) => (check.await.is_ok(), true),
        Err(_) => (false, false),
    }
}

/// `requests` go to the two machines in turn: how many passed, and the trips.
async fn run(machines: &[RedisRates; 2], rate: RouteRate, requests: usize) -> (u32, u32) {
    let (mut passed, mut trips) = (0, 0);
    for at in 0..requests {
        let (ok, asked) = one(&machines[at % 2], rate).await;
        passed += u32::from(ok);
        trips += u32::from(asked);
    }
    (passed, trips)
}

#[tokio::test]
async fn two_machines_never_pass_the_limit_and_refuse_without_a_trip() {
    let Ok(at) = std::env::var("VECTOR2_TEST_VALKEY") else { return };
    for (limit, seconds) in [(5, 60), (100, 60), (1000, 60)] {
        let prefix = format!("r-{limit}-{}", std::process::id());
        let machines = [machine(&at, &prefix), machine(&at, &prefix)];
        let rate = RouteRate::new(limit, seconds).expect("rate");
        let (passed, trips) = run(&machines, rate, 2 * limit as usize + 40).await;
        println!("limit {limit}: {passed} passed, {trips} trips");
        // Every part was used: exactly the limit, by two machines together.
        assert_eq!(passed, limit);
        // One trip for each part, and one for each machine that was told no.
        assert!(trips <= limit / (limit / PARTS).max(1) + 2, "{trips} trips");
    }
}

#[tokio::test]
async fn a_part_that_one_machine_holds_is_not_given_to_another_and_ends_with_the_window() {
    let Ok(at) = std::env::var("VECTOR2_TEST_VALKEY") else { return };
    let prefix = format!("r-part-{}", std::process::id());
    let machines = [machine(&at, &prefix), machine(&at, &prefix)];
    let rate = RouteRate::new(100, 1).expect("rate");
    assert_eq!(one(&machines[0], rate).await, (true, true));
    let mut passed = 1;
    while one(&machines[1], rate).await.0 {
        passed += 1;
    }
    // The other four of the first machine's part.
    assert_eq!(passed, 96);
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert_eq!(one(&machines[1], rate).await, (true, true));
}

#[tokio::test]
async fn without_a_server_the_machine_counts() {
    let store = machine("127.0.0.1:1", "away");
    let rate = RouteRate::new(3, 60).expect("rate");
    let mut passed = 0;
    for _ in 0..10 {
        passed += u32::from(one(&store, rate).await.0);
    }
    assert_eq!(passed, 3);
}

#[tokio::test]
async fn requests_that_arrive_together_hold_no_more_than_one_part() {
    let Ok(at) = std::env::var("VECTOR2_TEST_VALKEY") else { return };
    let prefix = format!("r-burst-{}", std::process::id());
    let machines = [machine(&at, &prefix), machine(&at, &prefix)];
    let rate = RouteRate::new(100, 60).expect("rate");
    // All 20 are asked before the first answer arrives.
    let burst: Vec<_> = (0..20).map(|_| machines[0].ask([9; 32], rate).expect("asked").expect("a check")).collect();
    assert!(futures_util::future::join_all(burst).await.iter().all(Result::is_ok));
    let mut passed = 0;
    while one(&machines[1], rate).await.0 {
        passed += 1;
    }
    // 100, less the 20 that passed and the four that the first one holds.
    assert_eq!(passed, 76);
}
