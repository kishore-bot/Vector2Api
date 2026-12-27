//! `mail.send/1`: checks the message, builds the bytes, and runs one send with a single
//! deadline. The message is built before the first byte goes to the network, so a bad
//! message is refused with nothing sent.

use std::sync::Arc;

use rustls::ClientConfig;
use serde_json::Value;
use tokio::time::Instant;
use v2_sdk::{Call, Error, Host, Level, Reply, Val, Work};

use crate::address::bad;
use crate::deliver::{self, Envelope};
use crate::encode::has_bare_break;
use crate::fault::Fault;
use crate::ids;
use crate::kept::{self, Kept};
use crate::message::{self, Message};
use crate::mime;
use crate::session;
use crate::settings::MailSettings;

/// One mailer per instance. Clone is cheap: the settings and the TLS setup are shared.
#[derive(Clone)]
pub struct Mailer {
    pub(crate) settings: Arc<MailSettings>,
    pub(crate) tls: Option<Arc<ClientConfig>>,
    pub(crate) host: Option<Host>,
    pub(crate) kept: Kept,
}

/// The service `mail.send/1`. Args: `[message, key TEXT or NULL]`. Answers the Message-ID.
pub(crate) fn send(call: Call<Mailer>) -> Work {
    let mailer = call.instance().clone();
    match prepare(&call, &mailer.settings) {
        Ok((id, envelope, record)) => Box::pin(async move {
            // Checked and built as a real one, and then kept.
            if let Some(record) = record {
                mailer.kept.keep(&id, record);
                return Ok(Reply::from(Val::Text(id)));
            }
            run(mailer, id, envelope).await
        }),
        Err(error) => Box::pin(async move { Err(error) }),
    }
}

/// Reads and builds the message. Nothing leaves the process in this step.
fn prepare(call: &Call<Mailer>, settings: &MailSettings) -> Result<(String, Envelope, Option<Value>), Error> {
    let (message, key) = message::read(call.args()?)?;
    let record = v2_sdk::test::on().then(|| kept::record(&message, &settings.sender));
    let (id, envelope) = assemble(message, key, settings)?;
    Ok((id, envelope, record))
}

/// Checks the message against the settings and builds its bytes. Nothing is sent here.
pub(crate) fn assemble(
    message: Message,
    key: Option<String>,
    settings: &MailSettings,
) -> Result<(String, Envelope), Error> {
    let recipients = mime::recipients(&message);
    if recipients.len() > settings.max_recipients {
        return Err(bad(
            "recipients",
            &format!(
                "at most {} addresses in one message",
                settings.max_recipients
            ),
        ));
    }
    let domain = settings.sender.rsplit('@').next().unwrap_or("localhost");
    let id = ids::message_id(domain, key.as_deref())?;
    let data = mime::build(&message, settings, &id, &ids::date_now())?;
    if has_bare_break(&data) {
        return Err(bad(
            "message",
            "a bare line break was found; the message is not sent",
        ));
    }
    Ok((
        id,
        Envelope {
            sender: settings.sender.clone(),
            recipients,
            data,
        },
    ))
}

/// One send, with one deadline for all of it (`session::whole`).
pub(crate) async fn run(mailer: Mailer, id: String, envelope: Envelope) -> Result<Reply, Error> {
    let settings = mailer.settings.clone();
    let deadline = Instant::now() + session::whole(settings.timeout);
    let outcome: Result<usize, Fault> = async {
        let mut wire = session::open(&settings, mailer.tls.as_ref(), deadline).await?;
        let refused = deliver::transfer(&mut wire, &envelope).await?;
        session::quit(&mut wire).await;
        Ok(refused)
    }
    .await;
    match outcome {
        Ok(refused) => {
            if let (true, Some(host)) = (refused > 0, &mailer.host) {
                let text = format!(
                    "mail: the relay refused {refused} of {} recipients",
                    envelope.recipients.len()
                );
                host.log(Level::Warn, &text);
            }
            Ok(Reply::from(Val::Text(id)))
        }
        Err(fault) => Err(fault.into_error()),
    }
}
