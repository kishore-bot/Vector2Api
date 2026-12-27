//! The loop: lines in, a screen or plain lines out, until a signal or the end
//! of `vector2 pulse`.

use std::io::{self, IsTerminal};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::{MissedTickBehavior, interval};

use crate::args::Args;
use crate::draw::{self, Size};
use crate::model::Model;
use crate::read::{self, Line, Report};
use crate::screen::{self, NotSent, Writer};
use crate::source;

/// Lines that may wait for the loop, and texts that may wait for the terminal.
const LINES: usize = 1024;
const PLAIN_ROOM: usize = 256;
const DRAW_EVERY: Duration = Duration::from_millis(500);

fn size(color: bool) -> Size {
    let found = rustix::termios::tcgetwinsize(io::stdout()).ok();
    let part = |value: u16, usual: usize| if value == 0 { usual } else { usize::from(value) };
    Size {
        // One less: after a full line many terminals erase its last sign.
        width: found.map_or(80, |size| part(size.ws_col, 80)).clamp(21, 241) - 1,
        height: found.map_or(24, |size| part(size.ws_row, 24)).clamp(5, 120),
        color,
    }
}

/// Enter asks for the routes again. The terminal stays as it is: no raw mode.
fn keys() -> mpsc::Receiver<()> {
    let (tell, asked) = mpsc::channel(1);
    std::thread::spawn(move || {
        let mut line = String::new();
        while io::stdin().read_line(&mut line).is_ok_and(|read| read > 0) {
            line.clear();
            if tell.try_send(()).is_err() && tell.is_closed() {
                return;
            }
        }
    });
    asked
}

struct View {
    writer: Writer,
    full: bool,
    color: bool,
    skipped: u64,
}

impl View {
    /// `false`: nobody reads the output any more.
    fn put(&mut self, text: String) -> bool {
        match self.writer.send(text) {
            Ok(()) => true,
            Err(NotSent::Dropped) => {
                self.skipped += 1;
                true
            }
            Err(NotSent::Gone) => false,
        }
    }

    fn draw(&mut self, model: &Model) -> bool {
        !self.full || self.put(screen::frame(&draw::screen(model, size(self.color), Instant::now())))
    }

    /// The plain form of one line, before the model takes it.
    fn plain(&mut self, line: &Line, dropped: u64) -> bool {
        if self.full {
            return true;
        }
        let text = match line {
            Line::Pulse(pulse) => match (&pulse.request, &pulse.second) {
                (Some(request), _) => draw::request(request),
                (None, Some(second)) => draw::plain_second(second, dropped + self.skipped),
                (None, None) => return true,
            },
            Line::Newer(format) => format!("vector2 writes format {format}: update the module dashboard"),
            Line::Other(text) => text.clone(),
        };
        self.put(text + "\n")
    }
}

fn wait_for(kind: SignalKind) -> Result<Signal, String> {
    signal(kind).map_err(|error| format!("cannot wait for signals: {error}"))
}

fn read_routes(args: &Args) -> JoinHandle<Result<Report, String>> {
    tokio::spawn(source::report(args.app.clone()))
}

pub(crate) async fn run(args: Args) -> Result<ExitCode, String> {
    // Before the screen changes, so no signal can leave it changed.
    let mut interrupt = wait_for(SignalKind::interrupt())?;
    let mut end = wait_for(SignalKind::terminate())?;
    let mut hangup = wait_for(SignalKind::hangup())?;
    let mut quit = wait_for(SignalKind::quit())?;
    let dumb = std::env::var_os("TERM").is_some_and(|term| term == "dumb");
    let full = io::stdout().is_terminal() && !dumb;
    let color = full && std::env::var_os("NO_COLOR").is_none_or(|value| value.is_empty());

    let dropped = Arc::new(AtomicU64::new(0));
    let (send, mut lines) = mpsc::channel(LINES);
    let mut child = source::follow(&args.app, send, &dropped)?;
    let mut routes = Some(read_routes(&args));
    let mut asked_at = Instant::now();
    let mut asked = (full && io::stdin().is_terminal()).then(keys);

    let mut model = Model::default();
    let writer = Writer::start(full, if full { 1 } else { PLAIN_ROOM });
    let mut view = View {
        writer,
        full,
        color,
        skipped: 0,
    };
    if !full && !view.put(format!("{}\n", draw::not_measured())) {
        return Ok(ExitCode::SUCCESS);
    }
    let mut tick = interval(DRAW_EVERY);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    // `true` when `vector2 pulse` itself ended.
    let ended = loop {
        let alive = tokio::select! {
            _ = interrupt.recv() => break false,
            _ = end.recv() => break false,
            _ = hangup.recv() => break false,
            _ = quit.recv() => break false,
            found = lines.recv() => match found {
                Some(text) => {
                    let line = read::line(&text);
                    let shown = view.plain(&line, dropped.load(Relaxed));
                    model.take(line, Instant::now());
                    shown
                }
                None => break true,
            },
            Some(()) = async { asked.as_mut()?.recv().await } => {
                if routes.is_none() {
                    routes = Some(read_routes(&args));
                    asked_at = Instant::now();
                }
                true
            }
            answer = async { routes.as_mut()?.await.ok() }, if routes.is_some() => {
                routes = None;
                let answer = answer.unwrap_or_else(|| Err("reading the routes failed".to_owned()));
                model.routes(answer, Instant::now());
                view.full || draw::plain_routes(&model, Instant::now()).into_iter().all(|line| view.put(line + "\n"))
            }
            _ = tick.tick() => {
                if routes.is_none() && args.routes_every.is_some_and(|every| asked_at.elapsed() >= every) {
                    routes = Some(read_routes(&args));
                    asked_at = Instant::now();
                }
                model.dropped = dropped.load(Relaxed) + view.skipped;
                view.draw(&model)
            }
        };
        if !alive {
            break false;
        }
    };
    // Puts the terminal back before anything else is printed.
    drop(view);
    if let Some(reading) = routes {
        reading.abort();
        let _ = reading.await;
    }
    if !ended {
        let _ = child.kill().await;
        return Ok(ExitCode::SUCCESS);
    }
    let status = child.wait().await.map_err(|error| format!("vector2 pulse: {error}"))?;
    if status.success() {
        return Ok(ExitCode::SUCCESS);
    }
    for said in &model.said {
        eprintln!("{said}");
    }
    Err(format!("vector2 pulse ended ({status})"))
}
