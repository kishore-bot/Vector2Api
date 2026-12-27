//! Two caches on one server are two workers. Each step of a race is made by
//! hand, so the order is certain. Needs VECTOR2_TEST_VALKEY = "host:port".

use super::*;
use crate::cache::DEFAULT_BYTES;
use v2_valkey::Settings;

fn server() -> Option<String> {
    std::env::var("VECTOR2_TEST_VALKEY").ok()
}

fn prefix(name: &str) -> String {
    format!("t-{name}-{}", std::process::id())
}

fn worker_at(address: &str, prefix: &str, unsure: Duration) -> Arc<Cache> {
    let pairs = [("kind", "redis".to_owned()), ("url", format!("redis://{address}")), ("prefix", prefix.to_owned())];
    let pairs: Vec<(String, String)> = pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect();
    let settings = Settings::from_pairs(&pairs).expect("settings");
    let cache = Cache::new(DEFAULT_BYTES, unsure);
    let link = settings.link(Arc::new(|line| eprintln!("{line}"))).expect("link");
    let shared = Shared {
        link,
        prefix: prefix.to_owned(),
        flavor: "dev".into(),
        check: Duration::ZERO,
        max_value: 4096,
        databases: HashMap::from([(String::new(), "one".to_owned())]),
        counts: Counts::default(),
    };
    cache.share_with(Arc::new(shared), "");
    cache
}

fn tables(cache: &Cache) -> Set {
    Arc::new([cache.all(), cache.changed("notes")])
}

fn answer(text: &str) -> Out {
    Out::Json(text.as_bytes().to_vec())
}

/// The name of one call, the same in both workers.
fn name(cache: &Cache) -> Name {
    cache.server_name(&[7; 32], b"call").expect("has a server")
}

async fn look(cache: &Arc<Cache>) -> Look {
    cache.look(&tables(cache), Some(&name(cache))).await
}

fn found(look: &Look) -> Option<&Out> {
    look.found.as_ref().map(|(out, _)| out)
}

async fn keep(cache: &Arc<Cache>, look: Look, text: &str) {
    cache.keep_on_server(name(cache), look, &answer(text), Instant::now() + Duration::from_secs(60));
    tokio::time::sleep(Duration::from_millis(100)).await;
}

async fn write(cache: &Arc<Cache>) {
    let mut writes = cache.writing(&tables(cache).iter().skip(1).cloned().collect());
    cache.mark(&mut writes).await;
    writes.committing();
    writes.ended(&Ok::<(), crate::driver::Fault>(()));
    drop(writes);
    cache.send().await;
}

async fn say(address: &str, words: &[&str]) {
    let client = v2_valkey::redis::Client::open(format!("redis://{address}")).expect("client");
    let mut connection = client.get_multiplexed_async_connection().await.expect("connect");
    let mut command = cmd(words[0]);
    words[1..].iter().for_each(|word| {
        command.arg(*word);
    });
    let () = command.query_async(&mut connection).await.expect("command");
}

#[tokio::test]
async fn an_answer_is_shared_and_keeps_only_the_rest_of_its_life() {
    let Some(at) = server() else { return };
    let prefix = prefix("share");
    let (a, b) = (worker_at(&at, &prefix, Duration::ZERO), worker_at(&at, &prefix, Duration::ZERO));
    let first = look(&a).await;
    assert!(found(&first).is_none());
    keep(&a, first, "one").await;
    let second = look(&b).await;
    assert_eq!(found(&second), Some(&answer("one")));
    let ends = second.found.expect("found").1;
    assert!(ends <= Instant::now() + Duration::from_millis(59_950));
    assert_eq!(b.remote.get().expect("server").shared.counts.hits.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn a_read_from_before_a_write_is_never_given_after_it() {
    let Some(at) = server() else { return };
    let prefix = prefix("race");
    let (reader, writer) = (worker_at(&at, &prefix, Duration::ZERO), worker_at(&at, &prefix, Duration::ZERO));
    // The reader asked, and has the old row; the write ends; then it stores.
    let asked = look(&reader).await;
    write(&writer).await;
    keep(&reader, asked, "old").await;
    assert!(found(&look(&writer).await).is_none());
    assert!(found(&look(&reader).await).is_none());
}

#[tokio::test]
async fn a_writer_that_dies_before_it_says_so_leaves_no_old_answer() {
    let Some(at) = server() else { return };
    let prefix = prefix("dies");
    let (reader, writer) = (worker_at(&at, &prefix, Duration::ZERO), worker_at(&at, &prefix, Duration::ZERO));
    let asked = look(&reader).await;
    keep(&reader, asked, "old").await;
    let mut writes = writer.writing(&tables(&writer).iter().skip(1).cloned().collect());
    writer.mark(&mut writes).await;
    // Its process ends here: nothing more is sent.
    std::mem::forget(writes);
    let marked = look(&reader).await;
    assert!(marked.tokens.is_none() && found(&marked).is_none());
    assert!(reader.stamp(&tables(&reader), Instant::now()).is_none());
    tokio::time::sleep(Duration::from_millis(5_200)).await;
    let after = look(&reader).await;
    assert!(after.tokens.is_some() && found(&after).is_none());
}

#[tokio::test]
async fn a_server_that_lost_tokens_or_all_gives_nothing_old() {
    let Some(at) = server() else { return };
    let prefix = prefix("lost");
    let (a, b) = (worker_at(&at, &prefix, Duration::ZERO), worker_at(&at, &prefix, Duration::ZERO));
    let asked = look(&a).await;
    keep(&a, asked, "one").await;
    // Only the token of the table; the answer stays on the server.
    say(&at, &["DEL", &format!("{prefix}:dev::v:notes")]).await;
    let before = b.stamp(&tables(&b), Instant::now());
    assert!(found(&look(&b).await).is_none());
    assert_ne!(before, b.stamp(&tables(&b), Instant::now()), "the memory of the worker goes too");
}

#[tokio::test]
async fn erased_data_leaves_the_server_too() {
    let Some(at) = server() else { return };
    let prefix = prefix("purge");
    let a = worker_at(&at, &prefix, Duration::ZERO);
    let asked = look(&a).await;
    keep(&a, asked, "personal").await;
    let name = name(&a);
    let mut there = cmd("EXISTS");
    there.arg(&name.0);
    let link = &a.remote.get().expect("server").shared.link;
    assert_eq!(link.run::<i64>(&there).await, Some(1));
    a.purge().await;
    assert_eq!(link.run::<i64>(&there).await, Some(0));
}

#[tokio::test]
async fn without_a_server_nothing_is_older_than_the_check() {
    // Nothing listens there: port 1 is closed on this computer.
    let cache = worker_at("127.0.0.1:1", "away", Duration::ZERO);
    let before = cache.stamp(&tables(&cache), Instant::now());
    let began = Instant::now();
    let seen = look(&cache).await;
    assert!(seen.tokens.is_none() && found(&seen).is_none());
    assert!(began.elapsed() < Duration::from_millis(500));
    assert_ne!(before, cache.stamp(&tables(&cache), Instant::now()));
    // And the write that could not be sent keeps this worker from the server.
    write(&cache).await;
    assert!(tables(&cache).iter().skip(1).all(|table| table.owed.load(Ordering::SeqCst)));
}
