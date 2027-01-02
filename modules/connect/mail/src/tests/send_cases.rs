//! The send path against the fake relay, without TLS (`tls = "none"` on loopback),
//! and the STARTTLS check with a real TLS setup that has no roots.

use std::sync::Arc;
use std::time::Duration;

use rustls::{ClientConfig, RootCertStore, crypto::aws_lc_rs, version};

use super::fake::{Mode, Seen, serve};
use crate::message::{Attachment, Message};
use crate::secret::Secret;
use crate::send::{Mailer, assemble, run};
use crate::settings::{Login, MAX_MESSAGE, MailSettings, Tls};

fn settings(port: u16) -> MailSettings {
    MailSettings {
        host: "127.0.0.1".to_owned(),
        port,
        tls: Tls::Plain,
        login: None,
        sender: "noreply@example.com".to_owned(),
        ca_file: None,
        timeout: Duration::from_secs(5),
        max_recipients: 50,
        max_message_bytes: MAX_MESSAGE,
        max_attachment_bytes: 28 * 1024,
    }
}

fn message() -> Message {
    Message {
        to: vec!["ann@example.com".to_owned()],
        cc: vec!["carl@example.com".to_owned()],
        bcc: vec!["hidden@example.com".to_owned()],
        subject: "Hello".to_owned(),
        text: "Hi Ann".to_owned(),
        html: None,
        reply_to: None,
        attachments: Vec::new(),
    }
}

/// A TLS setup with no roots: enough to exist, never used for a handshake here.
fn empty_tls() -> Arc<ClientConfig> {
    let config = ClientConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
        .with_protocol_versions(&[&version::TLS12, &version::TLS13])
        .expect("TLS 1.2 and 1.3")
        .with_root_certificates(RootCertStore::empty())
        .with_no_client_auth();
    Arc::new(config)
}

/// Runs one send against a fake relay. Returns the error text, if any, and what the relay saw.
fn send_to(
    mut settings: MailSettings,
    tls: Option<Arc<ClientConfig>>,
    mode: Mode,
    message: Message,
) -> (Result<(), String>, Seen) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime");
    runtime.block_on(async move {
        let (port, relay) = serve(mode).await;
        settings.port = port;
        let (id, envelope) = assemble(message, None, &settings).expect("a valid message");
        let mailer = Mailer {
            settings: Arc::new(settings),
            tls,
            host: None,
            kept: Default::default(),
            places: Default::default(),
        };
        let result = run(mailer, id, envelope).await;
        let seen = relay.await.expect("the fake relay ends");
        (result.map(|_| ()).map_err(|e| e.message().to_owned()), seen)
    })
}

fn send(mode: Mode, message: Message) -> (Result<(), String>, Seen) {
    send_to(settings(0), None, mode, message)
}

#[test]
fn a_message_reaches_every_recipient_and_bcc_stays_out_of_the_headers() {
    let (result, seen) = send(Mode::Accept, message());
    assert!(result.is_ok(), "the send should succeed: {result:?}");
    assert!(
        seen.commands
            .iter()
            .any(|c| c == "MAIL FROM:<noreply@example.com>")
    );
    for who in ["ann@example.com", "carl@example.com", "hidden@example.com"] {
        assert!(
            seen.commands
                .iter()
                .any(|c| c == &format!("RCPT TO:<{who}>")),
            "missing RCPT for {who}"
        );
    }
    let data = String::from_utf8_lossy(&seen.data).into_owned();
    let headers = data.split("\r\n\r\n").next().unwrap_or("");
    assert!(headers.contains("Subject: Hello"));
    assert!(
        !headers.contains("hidden@example.com"),
        "bcc must not be in a header"
    );
}

#[test]
fn a_refused_recipient_list_is_relay_refused() {
    let (result, _) = send(Mode::RejectAll, message());
    assert!(
        result
            .err()
            .is_some_and(|text| text.starts_with("relay_refused"))
    );
}

#[test]
fn one_refused_recipient_of_two_still_counts_as_sent() {
    let mut two = message();
    two.bcc.clear();
    let (result, _) = send(Mode::RejectSecond, two);
    assert!(result.is_ok(), "a partial refusal is a send: {result:?}");
}

#[test]
fn a_drop_before_the_end_line_is_never_a_clean_success() {
    // The kernel may take the end line before the drop is seen, so either text is right.
    let (result, _) = send(Mode::DropBeforeEnd, message());
    let text = result.err().unwrap_or_default();
    assert!(
        text.starts_with("relay_unavailable") || text.starts_with("relay_unknown"),
        "got {text:?}"
    );
}

#[test]
fn a_drop_after_the_end_line_is_unknown() {
    let (result, _) = send(Mode::DropAfterEnd, message());
    assert!(
        result
            .err()
            .is_some_and(|text| text.starts_with("relay_unknown"))
    );
}

#[test]
fn bytes_sent_before_starttls_end_the_send() {
    let mut with_login = settings(0);
    with_login.tls = Tls::Starttls;
    with_login.login = Some(Login {
        user: "app".to_owned(),
        password: Secret::new("pw".to_owned()),
    });
    let (result, seen) = send_to(
        with_login,
        Some(empty_tls()),
        Mode::SmuggleAfterStarttls,
        message(),
    );
    let text = result.err().unwrap_or_default();
    assert!(
        text.contains("before STARTTLS"),
        "the STARTTLS check must be the one that fires: {text:?}"
    );
    assert!(
        !seen.commands.iter().any(|c| c.starts_with("AUTH")),
        "no AUTH may follow the injected reply"
    );
}

#[test]
fn the_default_limit_of_attachments_fits_in_one_message_with_two_bodies() {
    let mut whole = message();
    whole.html = Some("<p>Hi Ann</p>".to_owned());
    let settings = settings(25);
    whole.attachments.push(Attachment {
        file_name: "report.pdf".to_owned(),
        content_type: "application/pdf".to_owned(),
        data: vec![7; settings.max_attachment_bytes],
    });
    assert!(assemble(whole, None, &settings).is_ok());
}

#[test]
fn sixteen_sends_run_at_once_and_a_cancelled_one_frees_its_place() {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a runtime");
    runtime.block_on(async {
        // A relay that takes connections and never greets.
        let relay = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a port");
        let mut settings = settings(relay.local_addr().expect("an address").port());
        settings.timeout = Duration::from_secs(20);
        let (id, envelope) = assemble(message(), None, &settings).expect("a valid message");
        let mailer = Mailer {
            settings: Arc::new(settings),
            tls: None,
            host: None,
            kept: Default::default(),
            places: Default::default(),
        };
        let sends: Vec<_> = (0..20)
            .map(|_| tokio::spawn(run(mailer.clone(), id.clone(), envelope.clone())))
            .collect();
        let mut open = Vec::new();
        while let Ok(Ok((socket, _))) = tokio::time::timeout(Duration::from_millis(300), relay.accept()).await {
            open.push(socket);
        }
        assert_eq!(open.len(), 16);
        // One that holds a place and one that waits give up: the next in line starts.
        sends[19].abort();
        sends[0].abort();
        let next = tokio::time::timeout(Duration::from_secs(2), relay.accept()).await;
        assert!(next.is_ok(), "the place was not freed");
        sends.iter().for_each(tokio::task::JoinHandle::abort);
    });
}
