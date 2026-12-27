//! One child process of the app, as the parent sees it.

use std::time::Duration;

use tokio::process::{Child, Command};
use v2_config::{FLAVOR_VARIABLE, SERVICE_VARIABLE};

use crate::dev::Plan;
use crate::link::{Listen, Peer, VARIABLE};

/// How long a version may take to stop after one `stop` line.
const GRACE: Duration = Duration::from_secs(1);

pub struct Version {
    child: Child,
    /// None when the child died before it said hello.
    peer: Option<Peer>,
}

impl Version {
    /// Starts the child and waits for its hello. The child keeps the terminal,
    /// so `breakpoint()` in the app works.
    pub async fn start(plan: &Plan) -> Result<Self, String> {
        let listen = Listen::bind()
            .await
            .map_err(|error| format!("cannot open the link: {error}"))?;
        let value = listen
            .variable()
            .map_err(|error| format!("cannot open the link: {error}"))?;
        let mut command = Command::new(&plan.python);
        command.args(["-m", "vector2", "_child"]).arg(&plan.target);
        if let Some(host) = &plan.host {
            command.arg("--host").arg(host);
        }
        command
            .env(VARIABLE, value)
            .env(FLAVOR_VARIABLE, "dev")
            .kill_on_drop(true);
        if let Some(service) = &plan.service {
            command.env(SERVICE_VARIABLE, service);
        }
        let mut child = command
            .spawn()
            .map_err(|error| format!("cannot start {}: {error}", plan.python))?;
        let peer = tokio::select! {
            peer = listen.accept() => peer,
            _ = child.wait() => None,
        };
        Ok(Self { child, peer })
    }

    /// The text after `word`, or None when the child died or said something else.
    pub async fn says(&mut self, word: &str) -> Option<String> {
        match &mut self.peer {
            Some(peer) => peer.says(word).await,
            None => None,
        }
    }

    pub async fn tell(&mut self, line: &str) {
        if let Some(peer) = &mut self.peer {
            peer.tell(line).await;
        }
    }

    pub fn is_running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// Ends when the child has exited.
    pub async fn exited(&mut self) {
        let _ = self.child.wait().await;
    }

    /// Asks twice to stop: the first drains the requests, the second cuts them
    /// off. Then kills the child.
    pub async fn stop(&mut self) {
        if !self.is_running() {
            return;
        }
        for _ in 0..2 {
            self.tell("stop").await;
            if tokio::time::timeout(GRACE, self.child.wait()).await.is_ok() {
                return;
            }
        }
        let _ = self.child.start_kill();
        let _ = self.child.wait().await;
    }
}
