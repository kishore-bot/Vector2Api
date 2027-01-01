use std::cell::Cell;

use v2_sdk::Val;

use super::fake::{Memory, Sent};
use crate::caller::Caller;
use crate::dav::{Answer, Body, Dav, Request, serve};
use crate::headers::{self, Range};
use crate::link::{answer_head, name_of};
use crate::ready;
use crate::settings::Config;

fn caller(permissions: &[&str]) -> Caller {
    let permissions = permissions.iter().map(|&name| name.to_owned()).collect();
    Caller { asker: Val::Null, tenant: "acme".into(), user: "ann".into(), permissions }
}

struct App {
    files: Memory,
    config: Config,
    dav: Dav,
    who: Caller,
}

impl App {
    fn new(quota: u64) -> Self {
        let config = Config { quota, small: 4, dav: Some("/dav".into()), ..Config::default() };
        let dav = Dav::new();
        Self { files: Memory::default(), config, dav, who: caller(&["files:read", "files:write"]) }
    }

    async fn send(&self, method: &str, rest: &str, set: impl FnOnce(&mut Request)) -> Answer {
        let mut request = Request { method: method.into(), rest: rest.into(), ..Request::default() };
        set(&mut request);
        let mut body = Sent(Some(request.body.clone()));
        serve(&self.files, &self.config, &self.dav, &self.who, request, &mut body, 100).await.expect("answer")
    }

    async fn put(&self, path: &str, data: &[u8]) -> i64 {
        self.send("PUT", path, |request| request.body = data.to_vec()).await.status
    }
}

fn text(answer: &Answer) -> String {
    let Body::Bytes(bytes) = &answer.body else { return String::new() };
    String::from_utf8_lossy(bytes).into_owned()
}

#[tokio::test(flavor = "current_thread")]
async fn files_are_put_listed_moved_and_deleted() {
    let app = App::new(100);
    assert_eq!(app.put("a/one.txt", b"one").await, 201);
    assert_eq!(app.put("a/one.txt", b"uno").await, 204);
    assert_eq!(app.put("a", b"x").await, 409);
    let found = app.send("PROPFIND", "", |request| request.depth = Some("1".into())).await;
    assert!(found.status == 207 && text(&found).contains("<D:href>/dav/a/</D:href>"));
    assert_eq!(app.send("PROPFIND", "", |_| {}).await.status, 403);
    let get = app.send("GET", "a/one.txt", |request| request.range = Some("bytes=1-".into())).await;
    assert_eq!((get.status, text(&get)), (206, "no".to_owned()));
    app.put("big.bin", b"123456").await;
    let big = app.send("GET", "big.bin", |_| {}).await;
    assert_eq!(big.body, Body::Stream("big.bin".into(), None));
    let moved = app.send("MOVE", "a", |request| {
        request.destination = Some("https://x.example/dav/b".into());
        request.host = Some("x.example".into());
    });
    assert_eq!(moved.await.status, 201);
    assert!(app.files.0.borrow().contains_key("b/one.txt") && !app.files.0.borrow().contains_key("a/one.txt"));
    let into = app.send("COPY", "b", |request| request.destination = Some("/dav/b/c".into()));
    assert_eq!(into.await.status, 403);
    assert_eq!(app.send("DELETE", "b", |_| {}).await.status, 204);
    assert_eq!(app.send("DELETE", "", |_| {}).await.status, 403);
}

#[tokio::test(flavor = "current_thread")]
async fn quota_locks_and_permissions() {
    let mut app = App::new(5);
    assert_eq!(app.put("a", b"123").await, 201);
    assert_eq!(app.put("b", b"123").await, 507);
    let locked = app.send("LOCK", "a", |request| request.timeout = Some("Second-60".into())).await;
    let token = locked.headers.iter().find(|(name, _)| *name == "lock-token").map(|(_, value)| value.clone());
    let token = token.expect("token");
    assert_eq!(app.put("a", b"1").await, 423);
    let with = app.send("PUT", "a", |request| {
        request.if_header = Some(format!("({token})"));
        request.body = b"1".to_vec();
    });
    assert_eq!(with.await.status, 204);
    assert_eq!(app.send("UNLOCK", "a", |request| request.lock_token = Some(token)).await.status, 204);
    app.who = caller(&["files:read"]);
    let request = Request { method: "DELETE".into(), rest: "a".into(), ..Request::default() };
    let refused = serve(&app.files, &app.config, &app.dav, &app.who, request, &mut Sent(None), 100).await;
    assert_eq!(refused.expect_err("no permission").code(), "E_FORBIDDEN");
    for bad in ["../x", "a/.env", ".env"] {
        let request = Request { method: "GET".into(), rest: bad.into(), ..Request::default() };
        assert!(serve(&app.files, &app.config, &app.dav, &app.who, request, &mut Sent(None), 100).await.is_err(), "{bad}");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn unfinished_uploads_are_not_shared() {
    let app = App::new(100);
    app.files.0.borrow_mut().insert("_uploads/u/i/p0.1".into(), b"x".to_vec());
    let found = app.send("PROPFIND", "", |request| request.depth = Some("1".into())).await;
    assert!(!text(&found).contains("_uploads"));
    app.put("a", b"1").await;
    for (method, path, to) in [("GET", "_uploads/u/i/p0.1", None), ("COPY", "a", Some("/dav/_uploads/a"))] {
        let destination = to.map(str::to_owned);
        let request = Request { method: method.into(), rest: path.into(), destination, ..Request::default() };
        let refused = serve(&app.files, &app.config, &app.dav, &app.who, request, &mut Sent(None), 100).await;
        assert_eq!(refused.expect_err("hidden").code(), "E_FORBIDDEN", "{method}");
    }
}

#[test]
fn a_link_gives_the_name_of_its_file_and_needs_the_permission() {
    assert_eq!(name_of("t=ab&p=a%20b/c.png&e=1&s=x"), "a b/c.png");
    assert_eq!(name_of("t=ab"), "");
    assert!(caller(&["files:read"]).needs("files:read").is_ok());
    assert_eq!(caller(&["files:write"]).needs("files:read").expect_err("no").code(), "E_FORBIDDEN");
}

#[test]
fn a_link_serves_one_range_of_the_same_file_only() {
    let at = |range, if_range| answer_head("a.bin", 10, Some("\"v\""), range, if_range);
    assert_eq!(at(None, None).0, 200);
    let (status, headers, span) = at(Some("bytes=2-3"), Some("\"v\""));
    assert_eq!((status, span), (206, Some((2, 4))));
    assert!(headers.contains(&("content-range", "bytes 2-3/10".to_owned())));
    assert_eq!(at(Some("bytes=2-3"), Some("\"old\"")).0, 200);
    assert_eq!(at(Some("bytes=10-"), None).0, 416);
}

#[test]
fn webdav_needs_one_worker() {
    let about = |workers| Val::list([Val::from("dev"), Val::Int(workers)]);
    assert!(ready::check(true, &about(1)).is_ok());
    assert!(ready::check(false, &about(4)).is_ok());
    assert!(ready::check(true, &about(4)).is_err());
}

/// What is on the disk, as `name=text`.
fn disk(app: &App) -> Vec<String> {
    let files = app.files.0.borrow();
    files.iter().map(|(name, data)| format!("{name}={}", String::from_utf8_lossy(data))).collect()
}

async fn to(app: &App, method: &str, from: &str, into: &str, overwrite: Option<&str>) -> i64 {
    app.send(method, from, |request| {
        request.destination = Some(format!("/dav/{into}"));
        request.overwrite = overwrite.map(str::to_owned);
    })
    .await
    .status
}

#[tokio::test(flavor = "current_thread")]
async fn a_name_may_change_only_its_case_and_nothing_is_lost() {
    for folds in [true, false] {
        for overwrite in [None, Some("T"), Some("F")] {
            let app = App::new(1000);
            app.files.2.set(folds);
            app.put("a.txt", b"one").await;
            assert_eq!(to(&app, "MOVE", "a.txt", "A.txt", overwrite).await, 201, "{folds} {overwrite:?}");
            assert_eq!(disk(&app), ["A.txt=one"], "{folds} {overwrite:?}");
            app.put("Dir/x", b"1").await;
            app.put("Dir/in/y", b"2").await;
            assert_eq!(to(&app, "MOVE", "Dir", "dir", overwrite).await, 201, "{folds} {overwrite:?}");
            assert_eq!(disk(&app), ["A.txt=one", "dir/in/y=2", "dir/x=1"], "{folds} {overwrite:?}");
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn a_copy_onto_another_case_of_the_name_loses_nothing() {
    let app = App::new(1000);
    app.files.2.set(true);
    app.put("a.txt", b"one").await;
    app.put("Dir/x", b"1").await;
    // One file on this disk: it cannot be there twice.
    assert_eq!(to(&app, "COPY", "a.txt", "A.txt", None).await, 403);
    assert_eq!(to(&app, "COPY", "Dir", "dir", None).await, 403);
    assert_eq!(disk(&app), ["Dir/x=1", "a.txt=one"]);
    // Where the disk tells them apart, they are two.
    app.files.2.set(false);
    assert_eq!(to(&app, "COPY", "a.txt", "A.txt", None).await, 201);
    app.put("A.txt", b"two").await;
    assert_eq!(to(&app, "MOVE", "a.txt", "A.txt", Some("F")).await, 412);
    assert_eq!(to(&app, "MOVE", "a.txt", "A.txt", None).await, 204);
    assert_eq!(disk(&app), ["A.txt=one", "Dir/x=1"]);
}

/// A folder that is the source in another case, or lies in it, is the source.
#[tokio::test(flavor = "current_thread")]
async fn a_folder_does_not_go_into_itself_in_another_case() {
    let app = App::new(1000);
    app.files.2.set(true);
    app.put("Dir/x", b"1").await;
    for method in ["MOVE", "COPY"] {
        assert_eq!(to(&app, method, "Dir", "dir/new", None).await, 403, "{method}");
        assert_eq!(to(&app, method, "Dir/x", "dir", None).await, 403, "{method}");
    }
    assert_eq!(disk(&app), ["Dir/x=1"]);
}

#[tokio::test(flavor = "current_thread")]
async fn a_folder_is_copied_over_and_loses_what_the_source_has_not() {
    let app = App::new(100);
    app.put("a/x", b"new").await;
    app.put("b/x", b"old").await;
    app.put("b/y", b"gone").await;
    let done = app.send("COPY", "a", |request| request.destination = Some("/dav/b".into()));
    assert_eq!(done.await.status, 204);
    let files = app.files.0.borrow();
    assert_eq!((&files["b/x"][..], files.contains_key("b/y")), (&b"new"[..], false));
}

#[test]
fn a_stored_page_cannot_run_and_ranges_are_one() {
    let page = headers::download("x.html");
    assert!(page.iter().any(|(name, _)| *name == "content-disposition"));
    assert!(page.iter().any(|(name, value)| *name == "content-security-policy" && value.contains("sandbox")));
    assert!(headers::download("x.png").iter().all(|(name, _)| *name != "content-disposition"));
    assert_eq!(headers::range(Some("bytes=-2"), 10), Range::Part(8, 10));
    assert_eq!(headers::range(Some("bytes=10-"), 10), Range::Outside);
    assert_eq!(headers::range(Some("bytes=0-1,4-5"), 10), Range::Whole);
}

/// A body whose first piece is large enough to be written, with a wait behind it.
struct Slow(Option<Vec<u8>>);

impl crate::body::Body for Slow {
    async fn next(&mut self) -> Result<Option<Vec<u8>>, v2_sdk::Error> {
        let piece = self.0.take();
        if piece.is_none() {
            tokio::task::yield_now().await;
        }
        Ok(piece)
    }
}

#[tokio::test(flavor = "current_thread")]
async fn uploads_at_once_do_not_each_take_the_rest_of_the_quota() {
    let size = 256 << 10;
    let app = App::new(size as u64 + 10);
    let send = |path: &str| {
        let request = Request { method: "PUT".into(), rest: path.into(), ..Request::default() };
        let app = &app;
        async move {
            let mut body = Slow(Some(vec![0; size]));
            serve(&app.files, &app.config, &app.dav, &app.who, request, &mut body, 100).await.expect("answer").status
        }
    };
    let (first, second) = tokio::join!(send("a"), send("b"));
    assert_eq!((first.min(second), first.max(second)), (201, 507));
    // Free again: a small file still fits.
    assert_eq!(app.put("c", b"123").await, 201);
}

#[tokio::test(flavor = "current_thread")]
async fn a_file_that_is_stored_while_the_storage_is_listed_counts() {
    let app = App::new(10);
    app.files.5.set(true);
    let listing = app.put("a", b"1234567");
    let meanwhile = async {
        tokio::task::yield_now().await;
        // Kept by another write after the listing began: it is in no list yet.
        app.files.0.borrow_mut().insert("b".into(), b"1234567".to_vec());
        app.dav.usage.add("acme", 7);
        app.files.5.set(false);
    };
    assert_eq!(tokio::join!(listing, meanwhile).0, 507);
    assert_eq!(app.put("c", b"12345").await, 507, "the kept sum has it too");
}

/// A body that stops half way until `go` is set, so that other requests run in between.
struct Held<'a>(Option<Vec<u8>>, &'a Cell<bool>);

impl crate::body::Body for Held<'_> {
    async fn next(&mut self) -> Result<Option<Vec<u8>>, v2_sdk::Error> {
        let piece = self.0.take();
        if piece.is_none() {
            while !self.1.get() {
                tokio::task::yield_now().await;
            }
        }
        Ok(piece)
    }
}

/// A PUT of `data` that has begun, then `between`, then the rest of the PUT. Gives its status.
async fn put_around(app: &App, path: &str, data: Vec<u8>, between: impl Future<Output = ()>) -> i64 {
    let go = Cell::new(false);
    let request = Request { method: "PUT".into(), rest: path.into(), ..Request::default() };
    let mut body = Held(Some(data), &go);
    let put = async { serve(&app.files, &app.config, &app.dav, &app.who, request, &mut body, 100).await };
    let other = async {
        tokio::task::yield_now().await;
        between.await;
        go.set(true);
    };
    tokio::join!(put, other).0.expect("answer").status
}

#[tokio::test(flavor = "current_thread")]
async fn a_lock_taken_while_a_file_is_sent_keeps_it_out() {
    let app = App::new(100);
    app.put("a", b"old").await;
    let lock = async {
        assert_eq!(app.send("LOCK", "a", |_| {}).await.status, 200);
    };
    assert_eq!(put_around(&app, "a", b"new".to_vec(), lock).await, 423);
    assert_eq!(disk(&app), ["a=old"]);
}

#[tokio::test(flavor = "current_thread")]
async fn a_file_removed_while_it_is_sent_again_counts_in_full() {
    let size = 256 << 10;
    let app = App::new(size as u64 + 10);
    assert_eq!(app.put("f", &vec![1; size]).await, 201);
    let other = async {
        assert_eq!(app.send("DELETE", "f", |_| {}).await.status, 204);
        assert_eq!(app.put("g", &vec![2; size]).await, 201);
    };
    assert_eq!(put_around(&app, "f", vec![3; size], other).await, 507);
    assert!(!app.files.0.borrow().contains_key("f"));
}

#[tokio::test(flavor = "current_thread")]
async fn a_copy_that_runs_counts_for_an_upload() {
    let size = 256 << 10;
    let app = App::new(3 * size as u64 + 10);
    app.put("a", &vec![1; size]).await;
    app.put("b", &vec![1; size]).await;
    // Room for one more file: the copy or the upload, not both.
    app.files.3.set(true);
    let copy = to(&app, "COPY", "a", "c", None);
    let send = async {
        tokio::task::yield_now().await;
        app.put("d", &vec![2; size]).await
    };
    let (copied, sent) = tokio::join!(copy, send);
    assert_eq!((copied, sent), (201, 507));
}

#[tokio::test(flavor = "current_thread")]
async fn a_name_longer_than_storage_takes_holds_no_lock() {
    let app = App::new(100);
    let long = format!("{}/x", "a".repeat(600));
    let request = Request { method: "LOCK".into(), rest: long, ..Request::default() };
    let refused = serve(&app.files, &app.config, &app.dav, &app.who, request, &mut Sent(None), 100).await;
    assert_eq!(refused.expect_err("too long").code(), "E_VALIDATION");
}

#[tokio::test(flavor = "current_thread")]
async fn a_put_that_is_dropped_half_way_gives_its_upload_back() {
    let app = App::new(1 << 20);
    let go = Cell::new(false);
    let request = Request { method: "PUT".into(), rest: "a".into(), ..Request::default() };
    let mut body = Held(Some(vec![0; 10]), &go);
    let put = serve(&app.files, &app.config, &app.dav, &app.who, request, &mut body, 100);
    tokio::select! {
        biased;
        _ = put => panic!("the body has not ended"),
        () = tokio::task::yield_now() => {}
    }
    assert_eq!(*app.files.4.borrow(), [0]);
    // One that ends is not abandoned.
    app.put("b", b"x").await;
    assert_eq!(*app.files.4.borrow(), [0]);
}

#[tokio::test(flavor = "current_thread")]
async fn an_if_header_that_is_not_true_stops_the_request() {
    let app = App::new(1000);
    app.put("a", b"old").await;
    app.put("d/in", b"old").await;
    let lock = async |path: &str| {
        let locked = app.send("LOCK", path, |_| {}).await;
        locked.headers.iter().find(|(name, _)| *name == "lock-token").expect("token").1.clone()
    };
    let write = async |method: &str, path: &str, condition: String| {
        let request = |request: &mut Request| {
            request.if_header = Some(condition.clone());
            request.body = b"new".to_vec();
        };
        app.send(method, path, request).await.status
    };
    // No entity tag is given out, so none matches; an unknown token locks nothing.
    for condition in ["([\"abc\"])", "(<opaquelocktoken:none>)", "(<DAV:no-lock>)", "(", "()", "junk", "(Not)", ""] {
        for method in ["PUT", "DELETE"] {
            assert_eq!(write(method, "a", condition.to_owned()).await, 412, "{method} {condition:?}");
        }
    }
    assert_eq!(disk(&app), ["a=old", "d/in=old"]);
    assert_eq!(write("PUT", "a", "(Not <DAV:no-lock>)".to_owned()).await, 204);
    assert_eq!(write("PUT", "a", "(Not [\"abc\"])".to_owned()).await, 204);
    assert_eq!(write("PUT", "a", "([\"abc\"]) (Not <DAV:no-lock>)".to_owned()).await, 204);

    let token = lock("a").await;
    assert_eq!(write("PUT", "a", format!("(Not {token})")).await, 412);
    assert_eq!(write("PUT", "a", format!("({token} [\"abc\"])")).await, 412);
    assert_eq!(write("PUT", "a", format!("</dav/d/in> ({token})")).await, 412);
    assert_eq!(write("PUT", "a", format!("</dav/a> ({token})")).await, 204);
    assert_eq!(write("PUT", "a", format!("({token})")).await, 204);
    // A lock below a folder that is deleted, named with its address or without.
    let below = lock("d/in").await;
    assert_eq!(write("DELETE", "d", format!("</dav/d/in> ({below})")).await, 204);
    // A client that locked a folder sends its token with what it writes in it.
    let folder = lock("e").await;
    assert_eq!(write("PUT", "e/new", format!("({folder})")).await, 201);
    assert_eq!(write("PUT", "f/new", format!("({folder})")).await, 412);
}

#[tokio::test(flavor = "current_thread")]
async fn a_lock_token_works_only_for_who_made_the_lock() {
    let mut app = App::new(1000);
    app.put("a", b"old").await;
    let locked = app.send("LOCK", "a", |_| {}).await;
    let token = locked.headers.iter().find(|(name, _)| *name == "lock-token").expect("token").1.clone();
    app.who.user = "amy".into();
    let with = |request: &mut Request| {
        request.if_header = Some(format!("({token})"));
        request.body = b"new".to_vec();
    };
    assert_eq!(app.send("PUT", "a", with).await.status, 412);
    // A list that is true for another reason does not open the lock either.
    let beside = |request: &mut Request| {
        request.if_header = Some(format!("({token}) (Not <DAV:no-lock>)"));
        request.body = b"new".to_vec();
    };
    assert_eq!(app.send("PUT", "a", beside).await.status, 423);
    assert_eq!(app.send("LOCK", "a", with).await.status, 412);
    assert_eq!(app.send("UNLOCK", "a", |request| request.lock_token = Some(token.clone())).await.status, 409);
    assert_eq!(disk(&app), ["a=old"]);
    app.who.user = "ann".into();
    assert_eq!(app.send("PUT", "a", with).await.status, 204);
    assert_eq!(app.send("UNLOCK", "a", |request| request.lock_token = Some(token.clone())).await.status, 204);
}
