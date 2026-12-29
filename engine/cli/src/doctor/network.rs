//! The port of the server, and whether each database can be reached. A database
//! is only connected to: nothing is sent, and no password is read.

use std::io::ErrorKind;
use std::net::{TcpListener, UdpSocket};
use std::path::Path;
use std::time::Duration;

use toml::Value;
use v2_config::{EntryKind, ServerSettings};

use super::report::Report;

pub(super) const WAIT: Duration = Duration::from_secs(3);

pub(super) fn port(report: &mut Report, server: &ServerSettings) {
    let address = match v2_server::address(server) {
        Ok(address) => address,
        Err(error) => return report.fault("port", error.to_string(), "Set host in [server]"),
    };
    if address.port() == 0 {
        return report.ok("port", "0: the system picks a free one");
    }
    // HTTP/3 is UDP; HTTP/1.1 and HTTP/2 are TCP, only with `http_tcp`.
    let udp = Some(("UDP", UdpSocket::bind(address).map(drop)));
    let tcp = server.http_tcp.then(|| ("TCP", TcpListener::bind(address).map(drop)));
    for (kind, bound) in udp.into_iter().chain(tcp) {
        let check = format!("port {} {kind}", address.port());
        match bound {
            Ok(()) => report.ok(check, format!("free on {}", address.ip())),
            Err(error) if error.kind() == ErrorKind::AddrInUse => report.warning(
                check,
                "in use; this is fine when it is your own server that runs",
                "Stop the other program, or set another port in [server]",
            ),
            Err(error) => report.fault(check, format!("cannot be opened: {error}"), "Set another host or port in [server]"),
        }
    }
}

pub(super) fn databases(report: &mut Report, folder: &Path, entries: &[EntryKind], wait: Duration) {
    for entry in entries {
        let usual = match entry.kind.as_str() {
            "postgres" => 5432,
            "mysql" => 3306,
            "mongodb" => 27017,
            "neo4j" => 7687,
            "sqlite" => {
                sqlite(report, folder, entry);
                continue;
            }
            _ => continue,
        };
        let check = format!("database {}", entry.path());
        let text = |key: &str| entry.table.get(key).and_then(Value::as_str);
        let host = text("host").unwrap_or("127.0.0.1");
        let fix = format!("Start the server, or correct host and port in [{}]", entry.path());
        // An address with a login in it must never be printed.
        if host.contains('@') || host.contains("://") {
            report.fault(check, "host holds more than a host name", "Write the host alone; user is its own setting and the password a secret");
            continue;
        }
        if host.starts_with('/') {
            match Path::new(host).exists() {
                true => report.ok(check, format!("socket folder {host} is there (login not tried)")),
                false => report.fault(check, format!("no such socket folder {host}"), fix),
            }
            continue;
        }
        let number = entry.table.get("port").and_then(|port| match port {
            Value::Integer(number) => u16::try_from(*number).ok(),
            Value::String(text) => text.parse().ok(),
            _ => None,
        });
        if entry.table.contains_key("port") && number.is_none() {
            report.fault(check, "port is not a port number", fix);
            continue;
        }
        let port = number.unwrap_or(usual);
        match reach(host, port, wait) {
            Ok(()) => report.ok(check, format!("{host}:{port} is reachable (login not tried)")),
            Err(why) => report.fault(check, format!("{host}:{port} is not reachable: {why}"), fix),
        }
    }
}

/// The server of `[cache]`. The doctor opens no secret, so no login is tried.
pub(super) fn cache(report: &mut Report, pairs: &[(String, String)], wait: Duration) {
    let fix = "Start the server, or correct url, host or port in [cache]";
    match v2_valkey::Settings::from_pairs(pairs) {
        Err(error) => report.fault("cache", error, "Correct [cache]"),
        Ok(settings) => {
            let at = format!("{}:{}", settings.host, settings.port);
            match reach(&settings.host, settings.port, wait) {
                Ok(()) => report.ok("cache", format!("{at} is reachable (login not tried)")),
                Err(why) => report.fault("cache", format!("{at} is not reachable: {why}"), fix),
            }
        }
    }
}

/// Connects to any address of the host within `wait`, the name lookup included.
fn reach(host: &str, port: u16, wait: Duration) -> Result<(), String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    let done = runtime.block_on(async {
        let connect = async { tokio::net::TcpStream::connect((host, port)).await.map(drop) };
        match tokio::time::timeout(wait, connect).await {
            Ok(done) => done.map_err(|error| error.to_string()),
            Err(_) => Err("no answer in time".to_owned()),
        }
    });
    // A name lookup that hangs must not hold the command.
    runtime.shutdown_background();
    done
}

fn sqlite(report: &mut Report, folder: &Path, entry: &EntryKind) {
    let check = format!("database {}", entry.path());
    let name = entry.table.get("name").and_then(Value::as_str).unwrap_or_default();
    if name.is_empty() {
        return report.fault(check, "no name of a file", format!("Set name in [{}]", entry.path()));
    }
    if name == ":memory:" {
        return report.ok(check, "in memory");
    }
    let file = folder.join(name);
    if file.is_file() {
        report.ok(check, format!("the file {name} is there"));
    } else if file.parent().is_some_and(Path::is_dir) {
        report.ok(check, format!("the file {name} is not there yet; the start makes it"));
    } else {
        report.fault(check, format!("the folder of {name} is not there"), "Make the folder, or correct name");
    }
}
