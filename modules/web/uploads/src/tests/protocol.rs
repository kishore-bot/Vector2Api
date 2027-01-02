use v2_sdk::Val;

use super::fake::{Memory, Sent};
use crate::caller::Caller;
use crate::date;
use crate::layout;
use crate::service::{finish, serve};
use crate::settings::Config;
use crate::tus::{self, Answer, Asked};

fn caller(user: &str) -> Caller {
    Caller { asker: Val::Null, folder: layout::user_folder(user), tenant: "acme".into() }
}

fn asked(method: &str, id: &str) -> Asked {
    Asked { method: method.into(), id: id.into(), version: Some("1.0.0".into()), ..Asked::default() }
}

fn header<'a>(answer: &'a Answer, name: &str) -> &'a str {
    answer.headers.iter().find(|(key, _)| *key == name).map_or("", |(_, value)| value)
}

fn part(id: &str, offset: u64) -> Asked {
    let mut asked = asked("PATCH", id);
    asked.offset = Some(offset.to_string());
    asked.content_type = Some(tus::PART_TYPE.into());
    asked
}

fn body(bytes: &[u8]) -> Sent {
    Sent(vec![bytes.to_vec()], false)
}

async fn create(files: &Memory, config: &Config, who: &Caller, length: u64, now: u64) -> Answer {
    let mut post = asked("POST", "");
    post.length = Some(length.to_string());
    // "a.txt" and "text/plain"
    post.metadata = Some("filename YS50eHQ=,filetype dGV4dC9wbGFpbg==".into());
    serve(files, config, who, post, &mut body(b""), now).await.expect("answer")
}

/// A body that arrives slowly, so that requests run side by side.
struct Slow(Option<Vec<u8>>, usize);

impl crate::body::Body for Slow {
    async fn next(&mut self) -> Result<Option<Vec<u8>>, v2_sdk::Error> {
        for _ in 0..self.1 {
            tokio::task::yield_now().await;
        }
        Ok(self.0.take())
    }
}

#[tokio::test(flavor = "current_thread")]
async fn of_writers_at_one_offset_only_the_newest_is_told_that_it_is_stored() {
    // The older one is slower, or faster: what is told must be what is kept.
    for (first, second) in [(9, 3), (3, 9), (5, 5)] {
        let (files, config, who) = (Memory::default(), Config::default(), caller("ann"));
        let made = create(&files, &config, &who, 3, 100).await;
        let id = header(&made, "location").strip_prefix("/uploads?id=").expect("location").to_owned();
        let (mut one, mut two) = (Slow(Some(b"aaa".to_vec()), first), Slow(Some(b"bbb".to_vec()), second));
        let (one, two) = tokio::join!(
            serve(&files, &config, &who, part(&id, 0), &mut one, 200),
            serve(&files, &config, &who, part(&id, 0), &mut two, 200),
        );
        assert_eq!((one.expect("one").status, two.expect("two").status), (409, 204), "{first} {second}");
        let done = finish(&files, &who, &id, 200).await.expect("whole");
        assert_eq!(files.files.borrow()[&done.path], b"bbb");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn parts_go_on_after_a_cut_and_become_one_file() {
    let (files, config, who) = (Memory::default(), Config::default(), caller("ann"));
    let made = create(&files, &config, &who, 5, 100).await;
    assert_eq!(made.status, 201);
    let id = header(&made, "location").strip_prefix("/uploads?id=").expect("location").to_owned();
    let send = async |asked, bytes: &[u8]| serve(&files, &config, &who, asked, &mut body(bytes), 200).await;
    let ask = async |asked| send(asked, b"").await;
    assert_eq!(send(part(&id, 0), b"he").await.expect("part").status, 204);
    let head = ask(asked("HEAD", &id)).await.expect("head");
    assert_eq!((header(&head, "upload-offset"), header(&head, "upload-length")), ("2", "5"));
    // A part at the wrong place, or past the end, or with another type.
    assert_eq!(send(part(&id, 0), b"he").await.expect("part").status, 409);
    assert_eq!(send(part(&id, 2), b"llo!").await.expect("part").status, 413);
    let mut plain = part(&id, 2);
    plain.content_type = Some("text/plain".into());
    assert_eq!(send(plain, b"llo").await.expect("part").status, 415);
    let early = finish(&files, &who, &id, 200).await.expect_err("not complete");
    assert_eq!(early.code(), "E_CONFLICT");
    // Another user does not find it.
    let other = serve(&files, &config, &caller("bob"), asked("HEAD", &id), &mut body(b""), 200).await.expect("head");
    assert_eq!(other.status, 404);
    assert_eq!(finish(&files, &caller("bob"), &id, 200).await.expect_err("hidden").code(), "E_NOT_FOUND");

    assert_eq!(send(part(&id, 2), b"llo").await.expect("part").status, 204);
    let done = finish(&files, &who, &id, 200).await.expect("finished");
    assert_eq!((done.name.as_str(), done.kind.as_str(), done.size), ("a.txt", "text/plain", 5));
    assert_eq!(done.path, format!("uploads/{id}.txt"));
    assert_eq!(files.files.borrow()[&done.path], b"hello");
    assert!(files.files.borrow().keys().all(|path| !path.contains("/p")));
    assert_eq!(finish(&files, &who, &id, 200).await.expect("again"), done);
    let head = ask(asked("HEAD", &id)).await.expect("head");
    assert_eq!(header(&head, "upload-offset"), "5");
}

#[tokio::test(flavor = "current_thread")]
async fn sizes_open_uploads_and_age_are_limited() {
    let config = Config { max_size: 10, max_open: 1, seconds: 60, ..Config::default() };
    let (files, who) = (Memory::default(), caller("ann"));
    assert_eq!(create(&files, &config, &who, 11, 0).await.status, 413);
    let made = create(&files, &config, &who, 3, 0).await;
    let id = header(&made, "location").rsplit('=').next().expect("id").to_owned();
    assert_eq!(create(&files, &config, &who, 3, 1).await.status, 429);
    let gone = serve(&files, &config, &who, asked("HEAD", &id), &mut body(b""), 61).await.expect("head");
    assert_eq!(gone.status, 410);
    assert!(files.files.borrow().keys().all(|path| path.starts_with("_index/")));
    assert_eq!(create(&files, &config, &who, 3, 62).await.status, 201);
    let mut old = asked("POST", "");
    old.version = None;
    assert_eq!(serve(&files, &config, &who, old, &mut body(b""), 0).await.expect("answer").status, 412);
}

#[tokio::test(flavor = "current_thread")]
async fn the_quota_counts_declared_bytes_and_old_uploads_go_by_themselves() {
    let config = Config { seconds: 60, ..Config::default() };
    let (mut files, who) = (Memory::default(), caller("ann"));
    files.quota = Some(1000);
    assert_eq!(create(&files, &config, &who, 900, 0).await.status, 201);
    assert_eq!(create(&files, &config, &who, 200, 1).await.status, 507);
    crate::sweep::run(&files, 30).await.expect("sweep");
    assert!(files.files.borrow().keys().any(|path| path.starts_with("_uploads/")));
    crate::sweep::run(&files, 61).await.expect("sweep");
    assert!(files.files.borrow().is_empty(), "{:?}", files.files.borrow().keys());
}

#[tokio::test(flavor = "current_thread")]
async fn a_cut_keeps_what_arrived() {
    let (files, config, who) = (Memory::default(), Config::default(), caller("ann"));
    let made = create(&files, &config, &who, 6, 0).await;
    let id = header(&made, "location").rsplit('=').next().expect("id").to_owned();
    let mut cut = Sent(vec![b"ab".to_vec(), b"cd".to_vec()], true);
    let failed = serve(&files, &config, &who, part(&id, 0), &mut cut, 1).await;
    assert_eq!(failed.expect_err("cut").code(), "E_GONE");
    let head = serve(&files, &config, &who, asked("HEAD", &id), &mut body(b""), 2).await.expect("head");
    assert_eq!(header(&head, "upload-offset"), "4");
}

#[tokio::test(flavor = "current_thread")]
async fn one_broken_note_does_not_stop_the_clean_up() {
    let config = Config { seconds: 60, ..Config::default() };
    let (mut files, who) = (Memory::default(), caller("ann"));
    create(&files, &config, &who, 3, 0).await;
    create(&files, &config, &who, 3, 0).await;
    let notes: Vec<_> = files.files.borrow().keys().filter(|path| path.starts_with("_index/")).cloned().collect();
    files.broken = Some(notes[0].clone());
    assert!(crate::sweep::run(&files, 61).await.is_err());
    assert!(!files.files.borrow().contains_key(&notes[1]));
}

#[test]
fn words_of_the_protocol() {
    assert_eq!(date::http(784_111_777), "Sun, 06 Nov 1994 08:49:37 GMT");
    assert_eq!(tus::number(Some("12")), Some(12));
    for wrong in [None, Some(""), Some("-1"), Some("+1"), Some("99999999999999999999")] {
        assert_eq!(tus::number(wrong), None, "{wrong:?}");
    }
    assert_eq!(tus::metadata("junk,name x").1, "application/octet-stream");
    assert_eq!(tus::ending("A.JPG"), ".jpg");
    assert_eq!(tus::ending("a./../b"), "");
}

#[tokio::test(flavor = "current_thread")]
async fn uploads_started_at_once_do_not_pass_the_quota() {
    let (mut files, config, who) = (Memory::default(), Config::default(), caller("ann"));
    files.quota = Some(1000);
    let (first, second) = tokio::join!(create(&files, &config, &who, 900, 0), create(&files, &config, &who, 900, 0));
    assert!([first.status, second.status].iter().filter(|&&status| status == 201).count() <= 1);
    // One alone still fits, to the last byte.
    let (mut files, who) = (Memory::default(), caller("ann"));
    files.quota = Some(900);
    assert_eq!(create(&files, &config, &who, 900, 0).await.status, 201);
}

#[tokio::test(flavor = "current_thread")]
async fn a_removed_upload_leaves_no_note() {
    let (files, config, who) = (Memory::default(), Config::default(), caller("ann"));
    let made = create(&files, &config, &who, 3, 0).await;
    let id = header(&made, "location").rsplit('=').next().expect("id").to_owned();
    let gone = serve(&files, &config, &who, asked("DELETE", &id), &mut body(b""), 1).await.expect("removed");
    assert_eq!(gone.status, 204);
    assert!(files.files.borrow().is_empty(), "{:?}", files.files.borrow().keys());
}

/// The upload is removed while the bytes of its `PATCH` arrive.
struct Removing<'a> {
    files: &'a Memory,
    id: &'a str,
    sent: bool,
}

impl crate::body::Body for Removing<'_> {
    async fn next(&mut self) -> Result<Option<Vec<u8>>, v2_sdk::Error> {
        if !self.sent {
            self.sent = true;
            return Ok(Some(b"abc".to_vec()));
        }
        let (config, who) = (Config::default(), caller("ann"));
        serve(self.files, &config, &who, asked("DELETE", self.id), &mut body(b""), 1).await.expect("removed");
        Ok(None)
    }
}

#[tokio::test(flavor = "current_thread")]
async fn a_patch_during_a_delete_leaves_no_part() {
    let (files, config, who) = (Memory::default(), Config::default(), caller("ann"));
    let made = create(&files, &config, &who, 6, 0).await;
    let id = header(&made, "location").rsplit('=').next().expect("id").to_owned();
    let mut arriving = Removing { files: &files, id: &id, sent: false };
    let answer = serve(&files, &config, &who, part(&id, 0), &mut arriving, 1).await.expect("answer");
    assert_eq!(answer.status, 404);
    assert!(files.files.borrow().is_empty(), "{:?}", files.files.borrow().keys());
}

/// A client that starts many uploads at the same moment is refused, and what is
/// refused leaves nothing behind: else the notes grow with every try.
#[tokio::test(flavor = "current_thread")]
async fn a_refused_upload_leaves_no_note() {
    let (mut files, config, who) = (Memory::default(), Config::default(), caller("ann"));
    files.quota = Some(1000);
    for now in 0..3 {
        tokio::join!(create(&files, &config, &who, 900, now), create(&files, &config, &who, 900, now));
    }
    let kept = files.files.borrow();
    let uploads = kept.keys().filter(|path| path.starts_with("_uploads/")).count();
    let notes = kept.keys().filter(|path| path.starts_with("_index/")).count();
    assert_eq!(notes, uploads, "{:?}", kept.keys());
}

/// Each user alone stays in the quota when they start. Their bytes together
/// must not pass it either.
#[tokio::test(flavor = "current_thread")]
async fn users_of_one_tenant_do_not_pass_the_quota_together() {
    let (mut files, config) = (Memory::default(), Config::default());
    files.quota = Some(1000);
    let mut started = Vec::new();
    for user in ["ann", "bob"] {
        let who = caller(user);
        let made = create(&files, &config, &who, 900, 0).await;
        assert_eq!(made.status, 201);
        started.push((who, header(&made, "location").rsplit('=').next().expect("id").to_owned()));
    }
    let mut answers = Vec::new();
    for (who, id) in &started {
        let sent = serve(&files, &config, who, part(id, 0), &mut body(&[7; 900]), 1).await.expect("answer");
        answers.push(sent.status);
    }
    assert_eq!(answers, [204, 507]);
}

/// The parts of the same moment do not see each other in storage, only here.
#[tokio::test(flavor = "current_thread")]
async fn parts_of_the_same_moment_do_not_pass_the_quota_together() {
    let (mut files, config) = (Memory::default(), Config::default());
    let users = ["ann", "bob", "cat", "dan"].map(caller);
    let mut ids = Vec::new();
    for who in &users {
        let made = create(&files, &config, who, 400, 100).await;
        ids.push(header(&made, "location").strip_prefix("/uploads?id=").expect("location").to_owned());
    }
    files.quota = Some(1000);
    let data = vec![b'x'; 400];
    let send = async |at: usize| {
        serve(&files, &config, &users[at], part(&ids[at], 0), &mut body(&data), 200).await.expect("answer").status
    };
    let (a, b, c, d) = tokio::join!(send(0), send(1), send(2), send(3));
    let kept = [a, b, c, d].iter().filter(|status| **status == 204).count();
    assert!((1..=2).contains(&kept), "{a} {b} {c} {d}");
}

/// An upload that fills the quota to the last byte gets all its parts.
#[tokio::test(flavor = "current_thread")]
async fn an_upload_of_the_whole_quota_is_taken() {
    let (mut files, config, who) = (Memory::default(), Config::default(), caller("ann"));
    files.quota = Some(900);
    let made = create(&files, &config, &who, 900, 0).await;
    let id = header(&made, "location").rsplit('=').next().expect("id").to_owned();
    let sent = serve(&files, &config, &who, part(&id, 0), &mut body(&[7; 900]), 1).await.expect("answer");
    assert_eq!(sent.status, 204);
}

#[test]
fn a_user_of_one_tenant_takes_no_place_of_the_same_user_of_another() {
    let (mut one, other) = (caller("ann"), caller("ann"));
    one.tenant = "other".into();
    assert_ne!(one.sender(), other.sender());
}

/// Storage lists 10,000 files at most, and a finished upload keeps two until it
/// expires: without a bound a busy user could not start another one.
#[tokio::test(flavor = "current_thread")]
async fn the_records_of_finished_uploads_are_bounded_and_open_ones_stay() {
    let (files, config, who) = (Memory::default(), Config::default(), caller("ann"));
    let id = |n: u32| format!("{n:032x}");
    let put = |path: String| files.files.borrow_mut().insert(path, Vec::new());
    for n in 0..1005 {
        put(format!("{}/{}/i{}.3", who.folder, id(n), 5000 + u64::from(n)));
        put(format!("{}/{}/done", who.folder, id(n)));
        put(format!("uploads/{}.txt", id(n)));
    }
    // An open one that is older than all of them.
    put(format!("{}/{}/i4000.3", who.folder, id(9999)));
    assert_eq!(create(&files, &config, &who, 3, 0).await.status, 201);
    {
        let kept = files.files.borrow();
        let done: Vec<&String> = kept.keys().filter(|path| path.ends_with("/done")).collect();
        assert_eq!(done.len(), 1000);
        let there = |n: u32| kept.keys().any(|path| path.starts_with(&format!("{}/{}/", who.folder, id(n))));
        assert!(!there(0) && !there(4) && there(5) && there(1004) && there(9999), "the oldest finished ones went");
        // The finished files belong to the app.
        assert_eq!(kept.keys().filter(|path| path.starts_with("uploads/")).count(), 1005);
    }
    // One request forgets a few only: 20 at each of its two looks.
    for n in 2000..2100 {
        files.files.borrow_mut().insert(format!("{}/{}/i{}.3", who.folder, id(n), 5000 + u64::from(n)), Vec::new());
        files.files.borrow_mut().insert(format!("{}/{}/done", who.folder, id(n)), Vec::new());
    }
    assert_eq!(create(&files, &config, &who, 3, 0).await.status, 201);
    let done = files.files.borrow().keys().filter(|path| path.ends_with("/done")).count();
    assert_eq!(done, 1060);
}

/// A part of the same offset, and one that a cut delete left, count to the quota
/// until the upload is old: finishing removes them too.
#[tokio::test(flavor = "current_thread")]
async fn finishing_leaves_no_part_also_when_asked_again() {
    let (files, config, who) = (Memory::default(), Config::default(), caller("ann"));
    let made = create(&files, &config, &who, 5, 100).await;
    let id = header(&made, "location").strip_prefix("/uploads?id=").expect("location").to_owned();
    let sent = serve(&files, &config, &who, part(&id, 0), &mut body(b"hello"), 200).await;
    assert_eq!(sent.expect("part").status, 204);
    let short = format!("{}/{id}/p0.2", who.folder);
    files.files.borrow_mut().insert(short.clone(), b"he".to_vec());
    let parts = || files.files.borrow().keys().filter(|path| path.contains("/p0.")).count();
    finish(&files, &who, &id, 200).await.expect("finished");
    assert_eq!(parts(), 0);
    files.files.borrow_mut().insert(short.clone(), b"he".to_vec());
    finish(&files, &who, &id, 200).await.expect("again");
    assert_eq!(parts(), 0);
    // A part that cannot be removed does not hold a finished file back.
    files.files.borrow_mut().insert(short.clone(), b"he".to_vec());
    let mut stuck = files;
    stuck.broken = Some(short);
    finish(&stuck, &who, &id, 200).await.expect("still done");
}
