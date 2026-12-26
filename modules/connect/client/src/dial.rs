//! Makes one connection: name lookup, the address rule, TCP, TLS, and the HTTP
//! handshake (HTTP/2 when ALPN agrees, else HTTP/1.1).

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use hyper::client::conn::{http1, http2};
use hyper_util::rt::{TokioExecutor, TokioIo};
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
        handshake_h2(stream).await
    } else {
        handshake_h1(stream).await
    }
}

/// The addresses to connect to, in order. With `refuse_private` only public ones remain,
/// and the connection then uses exactly one of them.
async fn resolve(target: &Target, options: &Options) -> Result<Vec<SocketAddr>, Error> {
    let mut addresses: Vec<SocketAddr> = match target.host.parse::<IpAddr>() {
        Ok(ip) => vec![SocketAddr::new(ip, target.port)],
        Err(_) => lookup_host((target.host.as_str(), target.port))
            .await
            .map_err(|_| Error::new(Kind::Connect, "the host name could not be found"))?
            .collect(),
    };
    if addresses.is_empty() {
        return Err(Error::new(Kind::Connect, "the host name has no address"));
    }
    if options.refuse_private {
        addresses.retain(|address| address::is_public(address.ip()));
        if addresses.is_empty() {
            return Err(Error::new(Kind::Refused, "the address is private, loopback or link-local, and is refused"));
        }
    }
    Ok(addresses)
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

async fn handshake_h2<T>(io: T) -> Result<Sender, Error>
where
    T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (sender, connection) = http2::handshake(TokioExecutor::new(), TokioIo::new(io))
        .await
        .map_err(|_| Error::new(Kind::Protocol, "the HTTP/2 handshake failed"))?;
    tokio::spawn(async move {
        let _ = connection.await;
    });
    Ok(Sender::H2(sender))
}
