//! The envelope: MAIL FROM, RCPT TO for each recipient, DATA and the data itself.
//! This is the only place that sets `maybe_accepted`: just before the end line is
//! written. Before it, the relay cannot have the whole message. After it, only a
//! clear 4xx or 5xx reply says "not taken"; anything else means "may be taken".

use crate::encode::{END, dot_stuff};
use crate::fault::{Fault, Kind, from_reply};
use crate::wire::Wire;

#[cfg_attr(test, derive(Clone))]
pub(crate) struct Envelope {
    pub(crate) sender: String,
    pub(crate) recipients: Vec<String>,
    pub(crate) data: Vec<u8>,
}

/// Sends the envelope. Returns how many recipients the relay refused. The mail counts
/// as sent when at least one recipient was accepted, so a retry cannot send it twice.
pub(crate) async fn transfer(wire: &mut Wire, envelope: &Envelope) -> Result<usize, Fault> {
    wire.command(&format!("MAIL FROM:<{}>", envelope.sender))
        .await?;
    let answer = wire.reply().await?;
    if !answer.is_ok() {
        return Err(from_reply(answer.code, "MAIL FROM"));
    }
    let mut accepted = 0usize;
    let mut refused = Vec::new();
    for recipient in &envelope.recipients {
        wire.command(&format!("RCPT TO:<{recipient}>")).await?;
        let answer = wire.reply().await?;
        if answer.is_ok() {
            accepted += 1;
        } else {
            refused.push(answer.code);
        }
    }
    if accepted == 0 {
        let kind = if refused.iter().all(|code| *code >= 500) {
            Kind::Permanent
        } else {
            Kind::Temporary
        };
        return Err(Fault {
            kind,
            maybe_accepted: false,
            text: format!("every recipient was refused: {refused:?}"),
        });
    }
    wire.command("DATA").await?;
    let answer = wire.reply().await?;
    if answer.code != 354 {
        return Err(from_reply(answer.code, "DATA"));
    }
    wire.write(&dot_stuff(&envelope.data)).await?;
    // From here the relay may take the message. Nothing more is sent after the end line.
    finish(wire).await?;
    Ok(envelope.recipients.len() - accepted)
}

async fn finish(wire: &mut Wire) -> Result<(), Fault> {
    // A stray reply before the end line: the relay has nothing, so it is not "maybe".
    wire.ensure_quiet()?;
    let outcome = async {
        wire.write(END).await?;
        wire.reply().await
    }
    .await;
    match outcome {
        Ok(answer) if answer.code == 250 => Ok(()),
        Ok(answer) if (400..600).contains(&answer.code) => {
            Err(from_reply(answer.code, "the end of the data"))
        }
        Ok(answer) => Err(Fault {
            kind: Kind::Permanent,
            maybe_accepted: true,
            text: format!("the relay answered {} to the end of the data", answer.code),
        }),
        Err(fault) => Err(Fault {
            maybe_accepted: true,
            ..fault
        }),
    }
}
