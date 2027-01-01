//! `.vector/advisor/`: the tokens of today and the answers that were given. Only
//! this user reads it, and it does not grow without end.

use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use ring::digest::{SHA256, digest};
use serde_json::{Value, json};
use v2_config::private::{private_folder, replace};

const MOST_ANSWERS: usize = 64;

pub(crate) struct Store(PathBuf);

impl Store {
    pub fn open(root: &Path) -> Result<Self, String> {
        let folder = private_folder(root, "advisor")
            .map_err(|error| format!("cannot use .vector/advisor: {error}"))?;
        Ok(Self(folder))
    }

    /// Held while the count is read and written: the editor and a terminal may ask at once.
    fn lock(&self) -> Result<File, String> {
        let failed = |error| format!("cannot lock .vector/advisor: {error}");
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.0.join("usage.lock"))
            .map_err(failed)?;
        file.lock().map_err(failed)?;
        Ok(file)
    }

    fn today() -> u64 {
        SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs() / 86_400)
    }

    /// Tokens of today, days counted in UTC.
    pub fn used(&self) -> u64 {
        let text = fs::read_to_string(self.0.join("usage.json")).unwrap_or_default();
        let found: Value = serde_json::from_str(&text).unwrap_or_default();
        match found["day"].as_u64() == Some(Self::today()) {
            true => found["used"].as_u64().unwrap_or(0),
            false => 0,
        }
    }

    fn save(&self, used: u64) -> Result<(), String> {
        let text = json!({"day": Self::today(), "used": used}).to_string();
        replace(&self.0.join("usage.json"), &text, 0o600)
            .map_err(|error| format!("cannot write .vector/advisor: {error}"))
    }

    /// Puts the most that a question can cost aside, before it is sent.
    pub fn reserve(&self, tokens: u64, limit: u64) -> Result<(), String> {
        let _held = self.lock()?;
        let used = self.used();
        if used.saturating_add(tokens) > limit {
            return Err(format!(
                "the limit of the day would be passed: {used} of {limit} tokens are used and this \
                 question may take {tokens}. Raise day_limit in [advisor], or ask tomorrow"
            ));
        }
        self.save(used.saturating_add(tokens))
    }

    /// Replaces what was put aside by what was used.
    pub fn settle(&self, reserved: u64, used: u64) {
        if let Ok(_held) = self.lock() {
            let now = self.used().saturating_sub(reserved).saturating_add(used);
            // What cannot be written stays counted as before.
            let _ = self.save(now);
        }
    }

    fn answer(&self, url: &str, body: &[u8]) -> PathBuf {
        let all = [url.as_bytes(), b"\n", body].concat();
        let hash: String = digest(&SHA256, &all).as_ref()[..16].iter().map(|byte| format!("{byte:02x}")).collect();
        self.0.join(format!("answer-{hash}.txt"))
    }

    /// The address that the key of the vault of `flavor` goes to.
    pub fn address(&self, flavor: &str) -> Result<Option<String>, String> {
        match fs::read_to_string(self.0.join(format!("address-{flavor}.txt"))) {
            Ok(address) => Ok(Some(address)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(format!("cannot read .vector/advisor: {error}")),
        }
    }

    pub fn keep_address(&self, flavor: &str, address: &str) -> Result<(), String> {
        replace(&self.0.join(format!("address-{flavor}.txt")), address, 0o600)
            .map_err(|error| format!("cannot write .vector/advisor: {error}"))
    }

    /// The yes to Vector2 AI, as it was given.
    pub fn consent(&self) -> Option<Value> {
        serde_json::from_str(&fs::read_to_string(self.0.join("allowed.json")).ok()?).ok()
    }

    /// None takes it back.
    pub fn keep_consent(&self, given: Option<Value>) -> Result<(), String> {
        let path = self.0.join("allowed.json");
        let done = match given {
            Some(given) => replace(&path, &given.to_string(), 0o600),
            None if path.exists() => fs::remove_file(&path),
            None => Ok(()),
        };
        done.map_err(|error| format!("cannot write .vector/advisor: {error}"))
    }

    /// The changes of the last answer, for `advise --check N`.
    pub fn keep_changes(&self, text: &str) {
        // Without it `--check` says that there is none.
        let _ = replace(&self.0.join("last.json"), text, 0o600);
    }

    pub fn changes(&self) -> Option<String> {
        fs::read_to_string(self.0.join("last.json")).ok()
    }

    /// The answer that the same question had.
    pub fn known(&self, url: &str, body: &[u8]) -> Option<String> {
        fs::read_to_string(self.answer(url, body)).ok()
    }

    pub fn keep(&self, url: &str, body: &[u8], text: &str) {
        if replace(&self.answer(url, body), text, 0o600).is_err() {
            return;
        }
        let mut answers: Vec<(SystemTime, PathBuf)> = fs::read_dir(&self.0)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().starts_with("answer-"))
            .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
            .collect();
        answers.sort();
        let over = answers.len().saturating_sub(MOST_ANSWERS);
        for (_, path) in answers.into_iter().take(over) {
            let _ = fs::remove_file(path);
        }
    }
}
