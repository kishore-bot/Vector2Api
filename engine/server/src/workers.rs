//! Runs several copies of one program, one per seat, and keeps them running.
//!
//! The supervisor opens the sockets, so a worker that is replaced gets the same
//! ones. A worker writes one byte to its pipe when it serves. A worker that
//! ends before that never worked, so the supervisor stops with an error.

use std::ffi::OsString;
use std::fs::File;
use std::io;
use std::net::SocketAddr;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus};
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, kill_process};
use tokio::net::unix::pipe::Receiver;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::last_end::{CLEAN, SECOND};
use crate::seats::{self, RATE_FDS, REPLAY_FDS, SEAT};

/// A worker that lived this long was healthy: it is replaced at once.
const HEALTHY: Duration = Duration::from_secs(10);
const SHORTEST_PAUSE: Duration = Duration::from_millis(100);
const LONGEST_PAUSE: Duration = Duration::from_secs(5);

/// The pause before the next start of a worker. A healthy one has none; the
/// others wait twice as long each time, within the limits.
pub fn next_pause(previous: Duration, healthy: bool) -> Duration {
    match healthy {
        true => Duration::ZERO,
        false => (previous * 2).clamp(SHORTEST_PAUSE, LONGEST_PAUSE),
    }
}

/// What the supervisor runs and where.
pub struct Plan {
    /// Printed in the message that the port is open.
    pub host: String,
    /// The address to open. Port 0 picks a free one.
    pub address: SocketAddr,
    /// Number of workers, 1 to 64.
    pub count: usize,
    /// Also HTTP/1.1 and HTTP/2 on TCP.
    pub tcp: bool,
    /// Whether the routes have rate limits. Then the workers share the counters.
    pub rates: bool,
    /// Whether the app takes DPoP proofs. Then the workers share what was used.
    pub replay: bool,
    /// `[limits] drain`: what the workers have to end their requests.
    pub drain: Duration,
    pub program: PathBuf,
    /// The arguments of each worker. The same as this process got.
    pub args: Vec<OsString>,
}

/// Runs the workers until they have all ended. Returns the exit code: 0, or 1
/// when a worker could not serve or was cut off. Blocks the calling thread.
///
/// # Errors
/// The sockets cannot be opened, or the runtime cannot start.
pub fn supervise(plan: Plan) -> io::Result<i32> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let group = seats::open(plan.address, plan.count, plan.tcp, plan.rates, plan.replay)?;
        let (ready, reports) = unbounded_channel();
        let supervisor = Supervisor::new(plan, group, ready);
        supervisor.run(reports).await
    })
}

struct Worker {
    child: Option<Child>,
    /// Counts the starts. An old report of readiness is ignored.
    generation: u64,
    started: Instant,
    was_ready: bool,
    pause: Duration,
    /// Some while the worker waits to be started.
    start_at: Option<Instant>,
}

struct Supervisor {
    plan: Plan,
    udp: Vec<std::net::UdpSocket>,
    /// Closed when the workers are stopped, so new connections are refused.
    tcp: Vec<Option<std::net::TcpListener>>,
    rates: Vec<File>,
    replay: Vec<File>,
    addr: SocketAddr,
    workers: Vec<Worker>,
    ready: UnboundedSender<(usize, u64)>,
    stops: usize,
    /// When the next stop comes by itself. A worker whose event loop is held hears only
    /// the last one.
    next_stop: Option<Instant>,
    announced: bool,
    exit_code: i32,
}

impl Supervisor {
    fn new(plan: Plan, group: seats::Group, ready: UnboundedSender<(usize, u64)>) -> Self {
        let now = Instant::now();
        let workers = (0..plan.count)
            .map(|_| Worker {
                child: None,
                generation: 0,
                started: now,
                was_ready: false,
                pause: Duration::ZERO,
                start_at: Some(now),
            })
            .collect();
        Self {
            plan,
            udp: group.udp,
            tcp: group.tcp.into_iter().map(Some).collect(),
            rates: group.rates,
            replay: group.replay,
            addr: group.addr,
            workers,
            ready,
            stops: 0,
            next_stop: None,
            announced: false,
            exit_code: 0,
        }
    }

    async fn run(mut self, mut reports: UnboundedReceiver<(usize, u64)>) -> io::Result<i32> {
        let mut terminate = signal(SignalKind::terminate())?;
        let mut interrupt = signal(SignalKind::interrupt())?;
        let mut child_ended = signal(SignalKind::child())?;
        loop {
            if self.stops == 0 {
                self.start_due();
            }
            if self.stops > 0 && self.running() == 0 {
                break;
            }
            let wake = self.next_start();
            let give_up = self.next_stop;
            tokio::select! {
                _ = terminate.recv() => self.stop(),
                _ = interrupt.recv() => self.stop(),
                _ = child_ended.recv() => self.reap(),
                Some((index, generation)) = reports.recv() => self.ready(index, generation),
                () = wait_until(wake) => {}
                () = wait_until(give_up) => {
                    eprintln!("{} workers did not end in time and are cut off", self.running());
                    self.stop();
                }
            }
        }
        println!("stopped");
        Ok(self.exit_code)
    }

    fn running(&self) -> usize {
        self.workers.iter().filter(|w| w.child.is_some()).count()
    }

    fn next_start(&self) -> Option<Instant> {
        if self.stops > 0 {
            return None;
        }
        self.workers
            .iter()
            .filter(|w| w.child.is_none())
            .filter_map(|w| w.start_at)
            .min()
    }

    fn start_due(&mut self) {
        let now = Instant::now();
        for index in 0..self.workers.len() {
            let worker = &self.workers[index];
            let due = worker.child.is_none() && worker.start_at.is_some_and(|at| at <= now);
            if due && let Err(error) = self.start(index) {
                eprintln!("cannot start worker {index}: {error}");
                self.exit_code = 1;
                self.stop();
                return;
            }
        }
    }

    fn start(&mut self, index: usize) -> io::Result<()> {
        let (reader, writer) = std::io::pipe()?;
        let udp = self.udp[index].as_raw_fd();
        let tcp = self.tcp[index].as_ref().map(AsRawFd::as_raw_fd);
        let rates: Vec<RawFd> = self.rates.iter().map(AsRawFd::as_raw_fd).collect();
        let ready = writer.as_raw_fd();
        let seat = seats::seat_value(udp, tcp, self.seat(index), std::process::id(), ready);
        let rate_list: Vec<String> = rates.iter().map(i32::to_string).collect();
        let replay: Vec<RawFd> = self.replay.iter().map(AsRawFd::as_raw_fd).collect();
        let replay_list: Vec<String> = replay.iter().map(i32::to_string).collect();
        // Only the descriptors of this seat are passed on. The rest close on exec.
        let mut passed = vec![udp, ready];
        passed.extend(tcp);
        passed.extend(rates);
        passed.extend(replay);
        let mut command = Command::new(&self.plan.program);
        command
            .args(&self.plan.args)
            .env(SEAT, seat)
            .env(RATE_FDS, rate_list.join(","))
            .env(REPLAY_FDS, replay_list.join(","));
        // SAFETY: this runs in the child between fork and exec. It only clears
        // the close-on-exec flag of descriptors, which is allowed there.
        unsafe {
            command.pre_exec(move || {
                for fd in &passed {
                    if libc::fcntl(*fd, libc::F_SETFD, 0) == -1 {
                        return Err(io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
        let child = command.spawn()?;
        // Only the child keeps the write end, so the read end sees its end.
        drop(writer);
        let reader = Receiver::from_owned_fd(OwnedFd::from(reader))?;
        let generation = self.workers[index].generation + 1;
        let report = self.ready.clone();
        tokio::spawn(async move {
            if served(&reader).await {
                let _ = report.send((index, generation));
            }
        });
        let worker = &mut self.workers[index];
        worker.child = Some(child);
        worker.generation = generation;
        worker.started = Instant::now();
        worker.start_at = None;
        Ok(())
    }

    fn seat(&self, index: usize) -> v2_transport::Seat {
        v2_transport::Seat::new(index, self.plan.count).expect("the index is below the count")
    }

    fn reap(&mut self) {
        for index in 0..self.workers.len() {
            let Some(child) = self.workers[index].child.as_mut() else {
                continue;
            };
            match child.try_wait() {
                Ok(Some(status)) => {
                    self.workers[index].child = None;
                    self.lost(index, status);
                }
                Ok(None) => {}
                Err(error) => eprintln!("cannot check worker {index}: {error}"),
            }
        }
    }

    fn lost(&mut self, index: usize, status: ExitStatus) {
        let code = status
            .code()
            .unwrap_or_else(|| -status.signal().unwrap_or(0));
        if self.stops > 0 {
            // A worker that was stopped has cut off nothing. Ctrl+C reaches
            // the workers too, so SIGINT and SIGTERM are not failures.
            if code != 0 && code != -libc::SIGTERM && code != -libc::SIGINT {
                self.exit_code = 1;
            }
            return;
        }
        let worker = &mut self.workers[index];
        let healthy = worker.started.elapsed() >= HEALTHY;
        worker.pause = next_pause(worker.pause, healthy);
        let how = match code < 0 {
            true => format!("was killed by signal {}", -code),
            false => format!("ended with code {code}"),
        };
        if !worker.was_ready {
            // It never worked, so a restart will not help.
            eprintln!("worker {index} {how} before it could serve");
            self.exit_code = 1;
            self.stop();
            return;
        }
        worker.start_at = Some(Instant::now() + worker.pause);
        eprintln!(
            "worker {index} {how}, starting it again in {} s",
            worker.pause.as_secs_f64()
        );
    }

    fn ready(&mut self, index: usize, generation: u64) {
        let worker = &mut self.workers[index];
        if worker.generation != generation {
            return;
        }
        worker.was_ready = true;
        if !self.announced && self.workers.iter().all(|w| w.was_ready) {
            self.announced = true;
            self.announce();
        }
    }

    fn announce(&self) {
        let port = self.addr.port();
        let host = match self.plan.host.contains(':') {
            true => format!("[{}]", self.plan.host),
            false => self.plan.host.clone(),
        };
        let kinds = match self.plan.tcp {
            true => "HTTP/3, HTTP/2 and HTTP/1.1",
            false => "HTTP/3 only",
        };
        println!(
            "listening on https://{host}:{port} ({kinds}, {} workers)",
            self.workers.len()
        );
    }

    /// First finish what runs, then cut it off, then kill.
    fn stop(&mut self) {
        let signal = match self.stops {
            0 => Signal::TERM,
            1 => Signal::QUIT,
            _ => Signal::KILL,
        };
        let patience = if self.stops == 0 { self.plan.drain + CLEAN } else { SECOND };
        self.next_stop = Some(Instant::now() + patience);
        self.stops += 1;
        for tcp in &mut self.tcp {
            *tcp = None;
        }
        for worker in &mut self.workers {
            worker.start_at = None;
            let Some(child) = &worker.child else {
                continue;
            };
            if let Some(pid) = Pid::from_raw(child.id().cast_signed()) {
                let _ = kill_process(pid, signal);
            }
        }
    }
}

/// Waits for the one byte that a worker writes when it serves. False when the
/// worker ends first.
async fn served(reader: &Receiver) -> bool {
    let mut byte = [0_u8];
    loop {
        if reader.readable().await.is_err() {
            return false;
        }
        match reader.try_read(&mut byte) {
            Ok(read) => return read == 1,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(_) => return false,
        }
    }
}

async fn wait_until(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(tokio::time::Instant::from_std(at)).await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pauses_follow_the_rules_of_1_0_0() {
        let healthy = next_pause(Duration::from_secs(3), true);
        assert_eq!(healthy, Duration::ZERO);
        let first = next_pause(Duration::ZERO, false);
        assert_eq!(first, Duration::from_millis(100));
        let second = next_pause(first, false);
        assert_eq!(second, Duration::from_millis(200));
        let longest = (0..20).fold(Duration::ZERO, |p, _| next_pause(p, false));
        assert_eq!(longest, LONGEST_PAUSE);
    }
}
