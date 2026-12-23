//! `vector2-server MANIFEST`: serves the native parts of an app over HTTP/3,
//! and over HTTP/1.1 and HTTP/2 when `[server] http_tcp` is on, without
//! Python. See `vector build --native`.

use std::io::Write as _;
use std::net::{SocketAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use tokio::runtime::Handle;
use tokio::sync::oneshot;
use v2_db::Pool;
use v2_server::manifest::{Auth, Manifest};
use v2_server::tokens::DigestTokens;
use v2_server::vault::{KEY_FILE_VARIABLE, Vault};
use v2_server::{Bearers, app, database_settings, limits, not_native, oidc};
use v2_transport::{
    Http3, Listen, Sessions, TcpOptions, TcpServer, Tls, dev_certificate_files, serve_both,
};

/// How long `close` waits for queries that still run.
const CLOSE: Duration = Duration::from_secs(2);
/// How often unused connections are looked for.
const SWEEP: Duration = Duration::from_secs(60);
const FLAVOR_VARIABLE: &str = "VECTOR_FLAVOR";

const USAGE: &str = "usage: vector2-server MANIFEST [--allow-partial] [--folder DIR] \
[--host HOST] [--port PORT] [--cert FILE] [--key FILE]

Serves the native parts of an app over HTTP/3, and over HTTP/1.1 and HTTP/2 on
the same port when [server] http_tcp is on, without Python. Make MANIFEST
with `vector build --native`. Paths in it are relative to the project folder,
which is found from MANIFEST (.vector/native/...) unless --folder names it.
Without a certificate, the dev flavor uses the one of `vector run` in
.vector/cert.pem of that folder, and makes it when it is missing.";

#[derive(Default)]
struct Options {
    manifest: PathBuf,
    allow_partial: bool,
    folder: Option<PathBuf>,
    host: Option<String>,
    port: Option<u16>,
    cert: Option<PathBuf>,
    key: Option<PathBuf>,
}

fn options() -> Result<Options, String> {
    let mut found = Options::default();
    let mut manifest = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = |name: &str| args.next().ok_or_else(|| format!("{name} needs a value"));
        match arg.as_str() {
            "-h" | "--help" => return Err(USAGE.into()),
            "--allow-partial" => found.allow_partial = true,
            "--folder" => found.folder = Some(value("--folder")?.into()),
            "--host" => found.host = Some(value("--host")?),
            "--port" => {
                let port = value("--port")?;
                found.port = Some(
                    port.parse()
                        .map_err(|_| format!("--port {port} is not a port"))?,
                );
            }
            "--cert" => found.cert = Some(value("--cert")?.into()),
            "--key" => found.key = Some(value("--key")?.into()),
            other if other.starts_with('-') => {
                return Err(format!("unknown option {other}\n{USAGE}"));
            }
            other if manifest.is_none() => manifest = Some(PathBuf::from(other)),
            _ => return Err(USAGE.into()),
        }
    }
    found.manifest = manifest.ok_or(USAGE)?;
    Ok(found)
}

/// `<folder>/.vector/native/<file>` gives `<folder>`, else the current one.
fn folder_of(manifest: &Path) -> PathBuf {
    let parent = manifest.parent();
    let native = parent.filter(|p| p.file_name().is_some_and(|n| n == "native"));
    let dot = native
        .and_then(Path::parent)
        .filter(|p| p.file_name().is_some_and(|n| n == ".vector"));
    match dot.and_then(Path::parent) {
        Some(folder) if folder.as_os_str().is_empty() => PathBuf::from("."),
        Some(folder) => folder.to_path_buf(),
        None => PathBuf::from("."),
    }
}

fn variable(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("vector2-server: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let options = options()?;
    let bytes = std::fs::read(&options.manifest)
        .map_err(|e| format!("cannot read {}: {e}", options.manifest.display()))?;
    let manifest = Manifest::parse(&bytes)?;
    let folder = options
        .folder
        .clone()
        .unwrap_or_else(|| folder_of(&options.manifest));
    // Empty counts as unset, as in Python.
    if let Some(flavor) = variable(FLAVOR_VARIABLE)
        && flavor != manifest.flavor
    {
        return Err(format!(
            "the manifest was built for {}, but {FLAVOR_VARIABLE} is {flavor}. \
             Run `vector build --native --flavor {flavor}`",
            manifest.flavor
        ));
    }
    if matches!(manifest.auth, Some(Auth::Tokens { .. })) && manifest.flavor != "dev" {
        return Err("fixed tokens are for the dev flavor only. Configure [auth]".into());
    }
    let missing = not_native(&manifest);
    if !missing.is_empty() && !options.allow_partial {
        return Err(format!(
            "{} needs Python for these parts:\n  {}\nStart with --allow-partial to serve the rest; \
             those routes then answer 501",
            manifest.app,
            missing.join("\n  ")
        ));
    }
    for line in &manifest.warnings {
        eprintln!("vector2-server: note: {line}");
    }
    if !missing.is_empty() {
        eprintln!("vector2-server: not served (501): {}", missing.join("; "));
    }
    let (cert, key) = match (
        &options.cert,
        &options.key,
        &manifest.server.cert,
        &manifest.server.key,
    ) {
        (Some(cert), Some(key), _, _) => (cert.clone(), key.clone()),
        (None, None, Some(cert), Some(key)) => (folder.join(cert), folder.join(key)),
        // As `vector run`: dev makes a certificate for this computer, in the
        // same files, and every other flavor needs a real one.
        (None, None, None, None) if manifest.flavor == "dev" => {
            let (cert, key) = dev_certificate_files(&folder).map_err(|e| {
                let home = folder.join(".vector");
                format!("cannot make a certificate in {}: {e}", home.display())
            })?;
            eprintln!(
                "vector2-server: note: the dev certificate {} is only for this computer",
                cert.display()
            );
            (cert, key)
        }
        (None, None, None, None) => {
            let flavor = &manifest.flavor;
            return Err(format!(
                "{flavor} needs a certificate. Set cert and key in [flavors.{flavor}.server], \
                 or give --cert and --key"
            ));
        }
        _ => return Err("give --cert and --key, or set cert and key in [server]".into()),
    };
    let tls = Tls::from_pem_files(&cert, &key).map_err(|e| e.to_string())?;
    let host = options.host.as_deref().unwrap_or(&manifest.server.host);
    let port = options.port.unwrap_or(manifest.server.port);
    let addr: SocketAddr = (host, port)
        .to_socket_addrs()
        .ok()
        .and_then(|mut found| found.next())
        .ok_or_else(|| format!("cannot listen on {host}:{port}"))?;
    let limits = limits(&manifest.limits)?;
    let database = match &manifest.database {
        None => None,
        Some(spec) => {
            let password = match &spec.password {
                None => None,
                Some(name) => {
                    let key_file = variable(KEY_FILE_VARIABLE).map(PathBuf::from);
                    Some(Vault::open(&folder, &manifest.flavor, key_file)?.get(name)?)
                }
            };
            let settings = database_settings(spec, &folder, password)?;
            Some(DbThread::start(
                Pool::new(&settings).map_err(|e| e.to_string())?,
            )?)
        }
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let served = runtime.block_on(serve(
        &manifest,
        &folder,
        database.as_ref(),
        Http3 {
            listen: Listen::On(addr),
            tls,
            limits,
        },
    ));
    // Requests that are left are dropped with the runtime, which cancels
    // their queries before the pool closes.
    drop(runtime);
    if let Some(database) = database {
        database.stop();
    }
    served
}

async fn serve(
    manifest: &Manifest,
    folder: &Path,
    database: Option<&DbThread>,
    http3: Http3,
) -> Result<(), String> {
    if let Some(database) = database {
        let pool = database.pool.clone();
        database
            .runtime
            .spawn(async move { pool.query("SELECT 1", &[]).await })
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| format!("the database cannot be reached: {e}"))?;
    }
    let bearers = match &manifest.auth {
        None => Bearers::None,
        Some(Auth::Tokens { tokens }) => {
            let (tokens, names) = DigestTokens::new(tokens)?;
            Bearers::Fixed(Arc::new(tokens), names.into())
        }
        Some(Auth::Oidc(spec)) => {
            let started = oidc::start(spec, folder).await?;
            let verifier = started.verifier.clone();
            tokio::spawn(started.watch());
            Bearers::Identity(verifier)
        }
    };
    let app = app(
        manifest,
        &bearers,
        database.map(|db| (&db.pool, &db.runtime)),
    )?;
    let app = Arc::new(app);
    // Before `ready`, so a stop right after it still drains.
    let mut stops = Stops::listen().map_err(|e| e.to_string())?;
    let tcp = manifest.server.http_tcp;
    let extra = tcp.then(|| (http3.tls.clone_identity(), http3.limits.clone()));
    let (mut running, listener) = serve_both(http3, app.clone(), tcp)
        .await
        .map_err(|e| e.to_string())?;
    // Named, as its drop stops it.
    let mut sockets = match (listener, extra) {
        (Some(listener), Some((tls, limits))) => Some(
            TcpServer::serve_on(
                listener,
                tls,
                limits,
                app,
                Arc::new(Sessions::default()),
                TcpOptions {
                    http: true,
                    websocket_origins: None,
                    grpc: None,
                    graphql: None,
                },
            )
            .map_err(|e| e.to_string())?,
        ),
        _ => None,
    };
    // The first line is for programs that start this one with port 0.
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "ready {}", running.addr().port());
    let _ = out.flush();
    drop(out);
    let protocols = if sockets.is_some() {
        "HTTP/3, HTTP/2 and HTTP/1.1"
    } else {
        "HTTP/3"
    };
    eprintln!(
        "vector2-server: serving {} on https://{} ({protocols}), {} routes",
        manifest.app,
        running.addr(),
        manifest.routes.len()
    );
    loop {
        tokio::select! {
            report = running.finished() => {
                // As `App.run`: requests that were cut off are a failure.
                let cut_off = report.map_err(|e| e.to_string())?.cut_off;
                if cut_off > 0 {
                    return Err(format!("{cut_off} requests were cut off"));
                }
                return Ok(());
            }
            // First signal: finish what runs. Second: cut it off. TCP closes
            // at the first, as in the Python-hosted server.
            () = stops.next() => {
                drop(sockets.take());
                running.stop();
            }
        }
    }
}

/// Stop requests from the system: SIGTERM and SIGINT, or Ctrl+C and Ctrl+Break on Windows.
#[cfg(unix)]
struct Stops(tokio::signal::unix::Signal, tokio::signal::unix::Signal);
#[cfg(windows)]
struct Stops(
    tokio::signal::windows::CtrlC,
    tokio::signal::windows::CtrlBreak,
);

impl Stops {
    fn listen() -> std::io::Result<Self> {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal};
            Ok(Self(
                signal(SignalKind::terminate())?,
                signal(SignalKind::interrupt())?,
            ))
        }
        #[cfg(windows)]
        {
            Ok(Self(
                tokio::signal::windows::ctrl_c()?,
                tokio::signal::windows::ctrl_break()?,
            ))
        }
    }

    async fn next(&mut self) {
        tokio::select! {
            _ = self.0.recv() => {}
            _ = self.1.recv() => {}
        }
    }
}

/// The pool lives on a thread and a runtime of its own, as in the
/// Python-hosted server.
struct DbThread {
    pool: Pool,
    runtime: Handle,
    stop: oneshot::Sender<()>,
    thread: std::thread::JoinHandle<()>,
}

impl DbThread {
    fn start(pool: Pool) -> Result<Self, String> {
        let (stop, mut stopped) = oneshot::channel::<()>();
        let (started, start) = mpsc::channel();
        let of_thread = pool.clone();
        let thread = std::thread::Builder::new()
            .name("vector2-db".into())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime,
                    Err(e) => {
                        let _ = started.send(Err(e.to_string()));
                        return;
                    }
                };
                let _ = started.send(Ok(runtime.handle().clone()));
                runtime.block_on(async {
                    while tokio::time::timeout(SWEEP, &mut stopped).await.is_err() {
                        of_thread.close_unused();
                    }
                    of_thread.close(CLOSE).await;
                    // The connections say goodbye to the server.
                    tokio::task::yield_now().await;
                });
                runtime.shutdown_timeout(CLOSE);
            })
            .map_err(|e| e.to_string())?;
        let runtime = start
            .recv()
            .map_err(|_| "the database thread died".to_owned())??;
        Ok(Self {
            pool,
            runtime,
            stop,
            thread,
        })
    }

    fn stop(self) {
        let _ = self.stop.send(());
        let _ = self.thread.join();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_project_folder() {
        assert_eq!(
            folder_of(Path::new("/srv/shop/.vector/native/app.manifest")),
            PathBuf::from("/srv/shop")
        );
        assert_eq!(
            folder_of(Path::new(".vector/native/app.manifest")),
            PathBuf::from(".")
        );
        assert_eq!(
            folder_of(Path::new("/tmp/app.manifest")),
            PathBuf::from(".")
        );
    }
}
