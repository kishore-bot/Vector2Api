//! The start of a session: connect, greeting, EHLO, STARTTLS (when asked), a second
//! EHLO over TLS, then AUTH. The secret is sent only after TLS is up; the bytes the
//! relay sent before STARTTLS was done are not used (see `Wire::into_plain`).

use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use rustls::ClientConfig;
use tokio::net::TcpStream;
use tokio::time::{Instant, timeout};

use crate::fault::{Fault, from_reply};
use crate::reply::Reply;
use crate::settings::{Login, MailSettings, Tls};
use crate::tls;
use crate::wire::Wire;

pub(crate) async fn open(
    settings: &MailSettings,
    config: Option<&Arc<ClientConfig>>,
    deadline: Instant,
) -> Result<Wire, Fault> {
    let step = settings.timeout;
    let tcp = timeout(
        step,
        TcpStream::connect((settings.host.as_str(), settings.port)),
    )
    .await
    .map_err(|_| Fault::temporary("the relay did not accept the connection in time"))?
    .map_err(|_| Fault::temporary("the relay could not be reached"))?;
    let name = ehlo_name(&tcp)?;
    let mut wire = if settings.tls == Tls::Implicit {
        let config = config.ok_or_else(|| Fault::permanent("the TLS settings are missing"))?;
        let tls = tls::upgrade(tcp, config, &settings.host, step).await?;
        Wire::tls(tls, step, deadline)
    } else {
        Wire::plain(tcp, step, deadline)
    };
    let greeting = wire.reply().await?;
    if greeting.code != 220 {
        return Err(from_reply(greeting.code, "the greeting"));
    }
    let mut capabilities = ehlo(&mut wire, &name).await?;
    if settings.tls == Tls::Starttls {
        if !capabilities.has("STARTTLS") {
            return Err(Fault::permanent(
                "the relay does not offer STARTTLS. Use a relay with TLS",
            ));
        }
        wire.command("STARTTLS").await?;
        let answer = wire.reply().await?;
        if answer.code != 220 {
            return Err(from_reply(answer.code, "STARTTLS"));
        }
        let plain = wire.into_plain()?;
        let config = config.ok_or_else(|| Fault::permanent("the TLS settings are missing"))?;
        let tls = tls::upgrade(plain, config, &settings.host, step).await?;
        wire = Wire::tls(tls, step, deadline);
        capabilities = ehlo(&mut wire, &name).await?;
    }
    if let Some(login) = &settings.login {
        if !wire.is_tls() {
            return Err(Fault::permanent(
                "the password must not go over a connection without TLS",
            ));
        }
        authenticate(&mut wire, login, &capabilities).await?;
    }
    Ok(wire)
}

/// `[127.0.0.1]` or `[IPv6:::1]`: the address literal the EHLO name needs. It is the
/// local address of the socket, not a name of this computer.
fn ehlo_name(tcp: &TcpStream) -> Result<String, Fault> {
    let address = tcp
        .local_addr()
        .map_err(|_| Fault::temporary("the local address is not known"))?;
    Ok(match address.ip() {
        std::net::IpAddr::V4(ip) => format!("[{ip}]"),
        std::net::IpAddr::V6(ip) => format!("[IPv6:{ip}]"),
    })
}

async fn ehlo(wire: &mut Wire, name: &str) -> Result<Reply, Fault> {
    wire.command(&format!("EHLO {name}")).await?;
    let answer = wire.reply().await?;
    if !answer.is_ok() {
        return Err(from_reply(answer.code, "EHLO"));
    }
    Ok(answer)
}

/// AUTH PLAIN when the relay offers it, else LOGIN. Nothing else. The command text is
/// never put in an error, so the password cannot reach a log.
async fn authenticate(wire: &mut Wire, login: &Login, capabilities: &Reply) -> Result<(), Fault> {
    let mechanisms = capabilities.auth_mechanisms();
    if mechanisms.iter().any(|m| m == "PLAIN") {
        let token = STANDARD.encode(format!("\0{}\0{}", login.user, login.password.expose()));
        wire.command(&format!("AUTH PLAIN {token}")).await?;
        let answer = wire.reply().await?;
        return if answer.is_ok() {
            Ok(())
        } else {
            Err(from_reply(answer.code, "AUTH PLAIN"))
        };
    }
    if mechanisms.iter().any(|m| m == "LOGIN") {
        wire.command("AUTH LOGIN").await?;
        let asked = wire.reply().await?;
        if asked.code != 334 {
            return Err(from_reply(asked.code, "AUTH LOGIN"));
        }
        wire.command(&STANDARD.encode(login.user.as_bytes()))
            .await?;
        let asked = wire.reply().await?;
        if asked.code != 334 {
            return Err(from_reply(asked.code, "the user name"));
        }
        wire.command(&STANDARD.encode(login.password.expose().as_bytes()))
            .await?;
        let answer = wire.reply().await?;
        return if answer.is_ok() {
            Ok(())
        } else {
            Err(from_reply(answer.code, "the password"))
        };
    }
    Err(Fault::permanent(
        "the relay offers neither AUTH PLAIN nor AUTH LOGIN",
    ))
}

/// The end of the session. The mail is already done, so this waits at most a second and
/// its result does not matter.
pub(crate) async fn quit(wire: &mut Wire) {
    let bye = async {
        if wire.command("QUIT").await.is_ok() {
            let _ = wire.reply().await;
        }
    };
    let _ = timeout(Duration::from_secs(1), bye).await;
}

/// The limit that the whole session gets, for the caller to build a deadline from.
pub(crate) fn whole(step: Duration) -> Duration {
    step * 4
}
