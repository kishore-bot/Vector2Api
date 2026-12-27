//! Broken and hostile mail, and the forms that real mail has.

use super::*;

#[test]
fn text_attachment_and_gateway_results() {
    let raw = concat!(
        "From: Sender\r\nTo: Recipient\r\n",
        "Auto-Submitted: auto-generated\r\nContent-Type: multipart/mixed; boundary=sample\r\n\r\n",
        "--sample\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\nhello=20world\r\n",
        "--sample\r\nContent-Type: application/octet-stream\r\n",
        "Content-Disposition: attachment; filename=\"../../safe.txt\"\r\n",
        "Content-Transfer-Encoding: base64\r\n\r\nYWJj\r\n--sample--\r\n"
    );
    let wire = json!({"raw": STANDARD.encode(raw), "dkim": "pass"});
    let parsed = read(wire.as_object().unwrap()).unwrap();
    assert_eq!(parsed["text"], "hello world");
    assert_eq!(parsed["attachments"][0]["name"], "attachment-1-safe.txt");
    assert_eq!(safe_filename(2, "CON"), "attachment-2-CON");
    assert_eq!(safe_filename(3, "NUL.txt"), "attachment-3-NUL.txt");
    let long = format!("{}.end", "n".repeat(99));
    assert!(!safe_filename(4, &long).ends_with('.'));
    assert!(quoted(b"=+A").is_err());
    assert_eq!(parsed["attachments"][0]["data"], "YWJj");
    assert_eq!(parsed["dkim"], "pass");
    assert_eq!(parsed["automatic"], true);
}

#[test]
fn rejects_overlarge_raw_mail_and_unclosed_multipart() {
    let wire = json!({"raw": STANDARD.encode(vec![b'a'; MAX_MAIL + 1])});
    assert!(read(wire.as_object().unwrap()).is_err());
    let raw = "Content-Type: multipart/mixed; boundary=sample\n\n--sample\nSubject: a\n\nbody\n";
    let wire = json!({"raw": STANDARD.encode(raw)});
    assert_eq!(read(wire.as_object().unwrap()), Err("the final MIME boundary is missing"));
}

#[test]
fn rejects_a_hundred_nested_parts() {
    let mut raw = "Content-Type: text/plain\r\n\r\ntext".to_owned();
    for level in 0..100 {
        let boundary = format!("part-{level}");
        raw = format!("Content-Type: multipart/mixed; boundary={boundary}\r\n\r\n--{boundary}\r\n{raw}\r\n--{boundary}--");
    }
    let wire = json!({"raw": STANDARD.encode(raw)});
    assert_eq!(read(wire.as_object().unwrap()), Err("the MIME message has too many levels or parts"));
}

fn parsed(raw: &str) -> Map<String, Value> {
    read(json!({"raw": STANDARD.encode(raw)}).as_object().unwrap()).unwrap()
}

#[test]
fn names_and_subjects_in_encoded_words_are_read() {
    // One character split over two words, and space that only folds.
    let mail = parsed(
        "From: =?utf-8?Q?J=C3?=\r\n =?UTF-8?Q?=B6rg?= <jorg@example.test>\r\n\
         To: \"Last, First\" <a@example.test>, =?iso-8859-1?Q?Ren=E9?= <b@example.test>,\r\n \
         team: c@example.test, d@example.test;\r\n\
         Subject: Re: =?utf-8?B?w7xiZXI=?= and =?unknown?Q?x?= =?utf-8?X?y?=\r\n\r\ntext",
    );
    assert_eq!(mail["sender"], "jorg@example.test");
    assert_eq!(mail["sender_name"], "Jörg");
    assert_eq!(mail["subject"], "Re: über and =?unknown?Q?x?= =?utf-8?X?y?=");
    let to = json!(["a@example.test", "b@example.test", "c@example.test", "d@example.test"]);
    assert_eq!(mail["recipients"], to);
}

#[test]
fn an_encoded_word_cannot_make_an_address() {
    // `<boss@bank.test>, ` inside a shown name.
    let mail = parsed(
        "From: =?utf-8?Q?=3Cboss=40bank=2Etest=3E=2C?= <evil@example.test>\r\n\
         To: \"<x@bank.test>\" <y@example.test>, (z@bank.test) w@example.test\r\n\r\ntext",
    );
    assert_eq!(mail["sender"], "evil@example.test");
    assert_eq!(mail["sender_name"], "<boss@bank.test>,");
    assert_eq!(mail["recipients"], json!(["y@example.test", "w@example.test"]));
    assert_eq!(parsed("From: =?utf-8?Q?a=40b=2Etest?=\r\n\r\ntext")["sender"], "");
}

#[test]
fn file_names_are_made_safe_after_they_are_decoded() {
    for given in [
        "filename=\"=?utf-8?B?Li4vLi4veA==?=\"",
        "filename=\"=?utf-8?Q?=2E=2E=2F=2E=2E=2Fx?=\"",
        "filename*=utf-8''%2E%2E%2F%2E%2E%2Fx",
        "filename*0*=utf-8''%2E%2E%2F; filename*1=\"..\\\\x\"",
    ] {
        let mail = parsed(&format!("Content-Disposition: attachment; {given}\r\n\r\ndata"));
        assert_eq!(mail["attachments"][0]["name"], "attachment-1-x", "{given}");
    }
    let mail = parsed("Content-Disposition: attachment; filename*=utf-8''a%0D%0A%00b%C3%A9.txt\r\n\r\nd");
    assert_eq!(mail["attachments"][0]["name"], "attachment-1-a___bé.txt");
    assert!(safe_filename(1, &"é".repeat(300)).len() <= "attachment-1-".len() + MAX_NAME_BYTES);
}

#[test]
fn a_broken_extended_name_falls_back_to_the_plain_one() {
    for broken in [
        "filename*1=b",
        "filename*0=a; filename*0=b",
        "filename*=utf-8''%ZZ",
        "filename*=klingon''a",
    ] {
        let head = format!("attachment; {broken}; filename=\"plain;name\"");
        assert_eq!(params::file_name(&head, "filename").as_deref(), Some("plain;name"), "{broken}");
    }
    let many: String = (0..17).map(|at| format!("; filename*{at}=a")).collect();
    assert_eq!(params::file_name(&format!("attachment{many}"), "filename"), None);
    let long = format!("attachment; filename*=utf-8''{}", "a".repeat(1025));
    assert_eq!(params::file_name(&long, "filename"), None);
}

#[test]
fn latin_mail_and_long_headers_of_real_mail_are_read() {
    let trace: String = (0..150).map(|at| format!("Received: by hop-{at}\r\n")).collect();
    let folded = "References: <a@example.test>\r\n".to_owned() + &" <b@example.test>\r\n".repeat(100);
    let raw = format!(
        "{trace}{folded}X_Trace.id: 1\r\nContent-Type: text/plain; charset=ISO-8859-1\r\n\
         Content-Transfer-Encoding: quoted-printable\r\n\r\ncaf=E9 =80"
    );
    assert_eq!(parsed(&raw)["text"], "café €");
}

#[test]
fn bounces_and_lists_are_automatic() {
    for head in ["Return-Path: <>", "Precedence: bulk", "Auto-Submitted: auto-replied"] {
        assert_eq!(parsed(&format!("{head}\r\n\r\ntext"))["automatic"], true, "{head}");
    }
    assert_eq!(parsed("Return-Path: <a@example.test>\r\nAuto-Submitted: no\r\n\r\ntext")["automatic"], false);
}

#[test]
fn each_size_and_count_has_a_limit() {
    let refused = |raw: String| read(json!({"raw": STANDARD.encode(raw)}).as_object().unwrap()).is_err();
    let parts = "--b\r\n\r\nx\r\n".repeat(MAX_PARTS);
    assert!(refused(format!("Content-Type: multipart/mixed; boundary=b\r\n\r\n{parts}--b--")));
    assert!(refused(format!("\r\n{}", "x".repeat(MAX_TEXT + 1))));
    assert!(refused(format!("Content-Type: a/b\r\n\r\n{}", "x".repeat(MAX_PART + 1))));
    assert!(!refused(format!("Content-Type: a/b\r\n\r\n{}", "x".repeat(MAX_PART))));
    let many = "To: a@example.test, b@example.test\r\n".repeat(40);
    assert_eq!(parsed(&format!("{many}\r\ntext"))["recipients"].as_array().map(Vec::len), Some(MAX_RECIPIENTS));
}
