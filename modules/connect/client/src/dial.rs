//! Makes one connection: name lookup, the address rule, TCP, TLS, and the HTTP
//! handshake (HTTP/2 when ALPN agrees, else HTTP/1.1).

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use hyper::client::conn::{http1, http2};
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use rustls::ClientConfig;
use rustls::pki_types::ServerName;
use tokio::net::{TcpStream, lookup_host};
use tokio_rustls::TlsConnector;

use crate::address;
use crate::error::{Error, Kind};
use crate::options::Options;
use crate::sender::Sender;
use crate::target::Target;

/// Opens a connection to the target. The caller puts a time limit around it.
pub(crate) async fn open(target: &Target, options: &Options, tls: &Arc<ClientConfig>) -> Result<Sender, Error> {
    let addresses = resolve(target, options).await?;
    let tcp = connect_any(&addresses).await?;
    let _ = tcp.set_nodelay(true);
    if !target.https {
        return handshake_h1(tcp).await;
    }
    let name = ServerName::try_from(target.host.clone()).map_err(|_| Error::new(Kind::Refused, "the host name is not valid"))?;
    let stream = TlsConnector::from(Arc::clone(tls))
        .connect(name, tcp)
        .await
        .map_err(|_| Error::new(Kind::Tls, "the TLS handshake failed"))?;
    if stream.get_ref().1.alpn_protocol() == Some(b"h2") {
        handshake_h2(stream, PING_EVERY, PING_ANSWER).await
    } else {
        handshake_h1(stream).await
    }
}

/// An HTTP/2 connection is shared and kept, so it is asked whether it is still
/// there: one that does not answer is closed and not used again.
const PING_EVERY: Duration = Duration::from_secs(30);
const PING_ANSWER: Duration = Duration::from_secs(10);

/// At most this many addresses are kept or tried for one host.
const MAX_ADDRESSES: usize = 64;

/// The addresses to connect to, in order. A private answer refuses the whole name
/// when `refuse_private` is set. TCP only sees the addresses that passed this check.
async fn resolve(target: &Target, options: &Options) -> Result<Vec<SocketAddr>, Error> {
    if let Ok(ip) = target.host.parse::<IpAddr>() {
        return checked_addresses([SocketAddr::new(ip, target.port)], options.refuse_private);
    }
    let addresses = lookup_host((target.host.as_str(), target.port))
        .await
        .map_err(|_| Error::new(Kind::Connect, "the host name could not be found"))?;
    checked_addresses(addresses, options.refuse_private)
}

fn checked_addresses(
    addresses: impl IntoIterator<Item = SocketAddr>,
    refuse_private: bool,
) -> Result<Vec<SocketAddr>, Error> {
    let mut checked = Vec::new();
    for address in addresses {
        if checked.len() == MAX_ADDRESSES {
            return Err(Error::new(Kind::Refused, "the host name has too many addresses"));
        }
        if refuse_private && !address::is_public(address.ip()) {
            return Err(Error::new(Kind::Refused, "the address is private, loopback or link-local, and is refused"));
        }
        checked.push(address);
    }
    if checked.is_empty() {
        return Err(Error::new(Kind::Connect, "the host name has no address"));
    }
    Ok(checked)
}

/// The first address that accepts the connection.
async fn connect_any(addresses: &[SocketAddr]) -> Result<TcpStream, Error> {
    for address in addresses {
        if let Ok(stream) = TcpStream::connect(address).await {
            return Ok(stream);
        }
    }
    Err(Error::new(Kind::Connect, "the server did not accept the connection"))
}

async fn handshake_h1<T>(io: T) -> Result<Sender, Error>
where
    T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (sender, connection) = http1::handshake(TokioIo::new(io))
        .await
        .map_err(|_| Error::new(Kind::Protocol, "the HTTP/1.1 handshake failed"))?;
    tokio::spawn(async move {
        let _ = connection.await;
    });
    Ok(Sender::H1(sender))
}

async fn handshake_h2<T>(io: T, every: Duration, answer: Duration) -> Result<Sender, Error>
where
    T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (sender, connection) = http2::Builder::new(TokioExecutor::new())
        .timer(TokioTimer::new())
        .keep_alive_interval(every)
        .keep_alive_timeout(answer)
        .keep_alive_while_idle(true)
        .handshake(TokioIo::new(io))
        .await
        .map_err(|_| Error::new(Kind::Protocol, "the HTTP/2 handshake failed"))?;
    tokio::spawn(async move {
        let _ = connection.await;
    });
    Ok(Sender::H2(sender))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mixed_dns_answer_is_refused_in_either_order() {
        let public = "8.8.8.8:443".parse().expect("public address");
        let private = "[::ffff:127.0.0.1]:443".parse().expect("private address");
        for addresses in [[public, private], [private, public]] {
            let error = checked_addresses(addresses, true).expect_err("mixed answer");
            assert_eq!(error.kind(), Kind::Refused);
            assert!(!error.may_have_sent());
            assert_eq!(checked_addresses(addresses, false).expect("private addresses allowed"), addresses);
        }
    }

    #[tokio::test]
    async fn a_connection_that_says_nothing_is_closed() {
        let (near, far) = tokio::io::duplex(1 << 16);
        let short = Duration::from_millis(50);
        let sender = handshake_h2(near, short, short).await.expect("the handshake only writes");
        for _ in 0..100 {
            if sender.is_closed() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(sender.is_closed());
        drop(far);
    }

    #[tokio::test]
    async fn a_private_literal_is_refused_before_dialing() {
        let target = Target::parse("https://127.0.0.1/").expect("HTTPS target");
        let options = Options { refuse_private: true, ..Options::default() };
        let error = resolve(&target, &options).await.expect_err("private address");
        assert_eq!(error.kind(), Kind::Refused);
        assert!(!error.may_have_sent());
    }

    /// An address of this computer in any spelling is judged after the lookup.
    #[tokio::test]
    async fn every_spelling_of_a_local_address_is_refused() {
        let options = Options { refuse_private: true, ..Options::default() };
        for host in ["2130706433", "0x7f000001", "017700000001", "127.1", "0", "[::ffff:127.0.0.1]", "[::1]", "169.254.169.254", "localhost"] {
            let target = Target::parse(&format!("https://{host}/")).expect(host);
            let error = resolve(&target, &options).await.expect_err(host);
            assert_eq!(error.kind(), Kind::Refused, "{host}");
            assert!(!error.may_have_sent(), "{host}");
        }
    }

    #[test]
    fn public_answers_keep_the_resolver_order() {
        let addresses = ["[2606:4700::1111]:443".parse().expect("IPv6 address"), "8.8.8.8:443".parse().expect("IPv4 address")];
        assert_eq!(checked_addresses(addresses, true).expect("public addresses"), addresses);
    }

    #[test]
    fn missing_and_oversized_dns_answers_are_refused() {
        let address = "8.8.8.8:443".parse().expect("public address");
        assert_eq!(checked_addresses([], true).expect_err("empty answer").kind(), Kind::Connect);
        assert_eq!(checked_addresses([address; MAX_ADDRESSES], true).expect("at limit").len(), MAX_ADDRESSES);
        for refuse_private in [true, false] {
            let error = checked_addresses([address; MAX_ADDRESSES + 1], refuse_private).expect_err("over limit");
            assert_eq!(error.kind(), Kind::Refused);
            assert!(!error.may_have_sent());
        }
    }
}
