//! The second level of `@cached`, on a Redis or Valkey server that all workers
//! and machines share (`[cache]`).
//!
//! Each table has a token there: random bytes, new after every write. An answer
//! is stored with the tokens of its tables as they were before its read, and it
//! counts only while they are the same. A token that was lost is made anew, so
//! an emptied server can only miss. A write marks its tables before its commit;
//! while a mark stands, nothing of the table is kept or given. A mark that runs
//! out (its worker died, or the end of the commit is not known) gives the table
//! a new token.
//!
//! A worker asks again about a table after `check` seconds, or at the next call
//! after the server's message of a write.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use ring::digest::{Context, SHA256};
use v2_valkey::redis::cmd;
use v2_valkey::Link;

use crate::cache::send::Due;
use crate::cache::{wire, Cache, Set};
use crate::reply::Out;

/// How long a token or a mark lives without a write. Longer than any answer.
pub(super) const KEPT_MS: u64 = 7 * 86_400_000;
/// The bytes of one token.
const TOKEN: usize = 16;
/// The most answers on their way to the server at once.
const STORES: usize = 256;

/// Looks at the tables, and at one answer. KEYS: the marks, the tokens, then
/// the answer. ARGV: the number of tables, a new token, the life of a token.
const LOOK: &str = "local n=tonumber(ARGV[1]) \
    local t=redis.call('TIME') local now=t[1]*1000+math.floor(t[2]/1000) \
    local tokens,busy={},{} \
    for i=1,n do \
      local w,v=KEYS[i],KEYS[n+i] \
      if redis.call('ZREMRANGEBYSCORE',w,'-inf',now)>0 then redis.call('SET',v,ARGV[2],'PX',ARGV[3]) end \
      busy[i]=redis.call('ZCARD',w)>0 and '1' or '0' \
      local token=redis.call('GET',v) \
      if not token then redis.call('SET',v,ARGV[2],'PX',ARGV[3]) token=ARGV[2] end \
      tokens[i]=token \
    end \
    local found,left=false,0 \
    if KEYS[2*n+1] then found=redis.call('GET',KEYS[2*n+1]) left=redis.call('PTTL',KEYS[2*n+1]) end \
    return {table.concat(tokens),table.concat(busy),found,left}";

impl crate::cache::tables::Table {
    /// Ask the server again at the next call.
    pub(super) fn forget(&self) {
        self.seen.lock().unwrap_or_else(PoisonError::into_inner).checked = None;
    }
}

/// The tokens, which tables are busy, the kept answer and its life in ms.
type Answer = (Vec<u8>, Vec<u8>, Option<Vec<u8>>, i64);

/// What this worker knows of one table on the server.
#[derive(Default)]
pub(super) struct Seen {
    token: [u8; TOKEN],
    /// When it was last asked, while the answer still counts.
    checked: Option<Instant>,
    /// When the newest answer that counts was asked for.
    newest: Option<Instant>,
}

/// What `db.cache/1` gives: the server, and what tells the databases apart.
pub(crate) struct Shared {
    pub link: Link,
    pub prefix: String,
    pub flavor: String,
    pub check: Duration,
    pub max_value: usize,
    /// For each entry of `[db]`: a name of the database behind it.
    pub databases: HashMap<String, String>,
    pub counts: Counts,
}

#[derive(Default)]
pub(crate) struct Counts {
    pub hits: AtomicU64,
    pub misses: AtomicU64,
    /// Calls that went on without the server.
    pub fallbacks: AtomicU64,
}

/// The server, for the cache of one database entry.
pub(super) struct Remote {
    pub shared: Arc<Shared>,
    /// Before the keys of tokens and marks: every writer of the entry.
    pub space: String,
    /// Before the keys of answers: those of this database only.
    pub answers: String,
    /// The writes that the server has not been told of.
    pub due: Mutex<Due>,
    /// One sends at a time, so a caller also waits for what another one took.
    pub sending: tokio::sync::Mutex<()>,
    pub started: AtomicBool,
    pub marks: AtomicU64,
    storing: Arc<AtomicUsize>,
}

/// What one look found.
pub(crate) struct Look {
    /// The tokens before the database is read; None: keep nothing on the server.
    tokens: Option<Vec<u8>>,
    pub found: Option<(Out, Instant)>,
}

/// A key of an answer: the database, the statements and the call.
pub(crate) struct Name(String);

fn random() -> Option<[u8; TOKEN]> {
    let mut bytes = [0; TOKEN];
    getrandom::fill(&mut bytes).ok()?;
    Some(bytes)
}

impl Cache {
    /// Joins the shared server. Once; a later one is not taken.
    pub(crate) fn share_with(&self, shared: Arc<Shared>, entry: &str) {
        let space = format!("{}:{}:{entry}", shared.prefix, shared.flavor);
        let database = shared.databases.get(entry).cloned().unwrap_or_default();
        let answers = format!("{space}:a:{database}:");
        // Ids of marks start at a random place, so two workers never share one.
        let marks = random().map_or(1, |bytes| u64::from_le_bytes(bytes[..8].try_into().unwrap_or_default()) | 1);
        let _ = self.remote.set(Remote {
            shared,
            space,
            answers,
            due: Mutex::default(),
            sending: tokio::sync::Mutex::new(()),
            started: AtomicBool::new(false),
            marks: AtomicU64::new(marks),
            storing: Arc::default(),
        });
    }

    pub(crate) fn has_server(&self) -> bool {
        self.remote.get().is_some()
    }

    /// The key on the server of a call: `plan` names the compiled statements and
    /// `call` the arguments, tenant and caller.
    pub(crate) fn server_name(&self, plan: &[u8; 32], call: &[u8]) -> Option<Name> {
        let remote = self.remote.get()?;
        let mut hash = Context::new(&SHA256);
        hash.update(plan);
        hash.update(call);
        let mut name = remote.answers.clone();
        for byte in hash.finish().as_ref() {
            use std::fmt::Write;
            let _ = write!(name, "{byte:02x}");
        }
        Some(Name(name))
    }

    /// Asks about the tables when what is known of one is older than `check`.
    pub(crate) async fn fresh(self: &Arc<Self>, tables: &Set) {
        let Some(remote) = self.remote.get() else { return };
        self.start(remote);
        let check = remote.shared.check;
        let now = Instant::now();
        let fresh = tables.iter().all(|table| {
            let seen = table.seen.lock().unwrap_or_else(PoisonError::into_inner);
            seen.checked.is_some_and(|at| now.duration_since(at) < check)
        });
        if !fresh {
            self.look(tables, None).await;
        }
    }

    /// One trip: the tokens of the tables, and the answer of `name` when it was
    /// stored under them. Without the server, what was not asked for `check`
    /// seconds counts as changed, so no kept answer is older than that.
    pub(crate) async fn look(self: &Arc<Self>, tables: &Set, name: Option<&Name>) -> Look {
        let none = Look { tokens: None, found: None };
        let Some(remote) = self.remote.get() else { return none };
        // The server does not know of a write of this worker: its answers of
        // these tables are old.
        if tables.iter().any(|table| table.owed.load(Ordering::SeqCst)) {
            self.send().await;
            if tables.iter().any(|table| table.owed.load(Ordering::SeqCst)) {
                remote.shared.counts.fallbacks.fetch_add(1, Ordering::Relaxed);
                self.unknown(tables, remote.shared.check);
                return none;
            }
        }
        let Some(new) = random() else { return none };
        let mut look = cmd("EVAL");
        let keys = 2 * tables.len() + usize::from(name.is_some());
        look.arg(LOOK).arg(keys);
        for table in tables.iter() {
            look.arg(format!("{}:w:{}", remote.space, table.name));
        }
        for table in tables.iter() {
            look.arg(format!("{}:v:{}", remote.space, table.name));
        }
        if let Some(Name(name)) = name {
            look.arg(name);
        }
        look.arg(tables.len()).arg(&new[..]).arg(KEPT_MS);
        let asked = Instant::now();
        let answer: Option<Answer> = remote.shared.link.run(&look).await;
        let Some((tokens, busy, found, left)) =
            answer.filter(|(tokens, busy, ..)| tokens.len() == tables.len() * TOKEN && busy.len() == tables.len())
        else {
            remote.shared.counts.fallbacks.fetch_add(1, Ordering::Relaxed);
            self.unknown(tables, remote.shared.check);
            return none;
        };
        for ((table, token), busy) in tables.iter().zip(tokens.as_chunks::<TOKEN>().0).zip(&busy) {
            let mut seen = table.seen.lock().unwrap_or_else(PoisonError::into_inner);
            // An answer to an older question says nothing new.
            if seen.newest.is_some_and(|newest| newest > asked) {
                continue;
            }
            seen.newest = Some(asked);
            let busy = *busy == b'1';
            if seen.token != *token || busy {
                table.moved_elsewhere();
            }
            seen.token = *token;
            seen.checked = (!busy).then_some(asked);
            table.busy.store(busy, Ordering::SeqCst);
        }
        if busy.contains(&b'1') {
            return none;
        }
        if name.is_none() {
            return none;
        }
        let found = found.and_then(|value| {
            let (stored, answer) = value.split_at_checked(tokens.len())?;
            let left = u64::try_from(left).ok().filter(|left| *left > 0)?;
            // Counted from before the question, so the answer never lives longer.
            (stored == tokens).then(|| wire::read(answer)).flatten().map(|out| (out, asked + Duration::from_millis(left)))
        });
        let count = if found.is_some() { &remote.shared.counts.hits } else { &remote.shared.counts.misses };
        count.fetch_add(1, Ordering::Relaxed);
        Look { tokens: Some(tokens), found }
    }

    /// The server could not be asked: what was not asked for `check` counts as
    /// changed.
    fn unknown(&self, tables: &Set, check: Duration) {
        let now = Instant::now();
        for table in tables.iter() {
            let mut seen = table.seen.lock().unwrap_or_else(PoisonError::into_inner);
            table.busy.store(false, Ordering::SeqCst);
            if seen.checked.is_none_or(|at| now.duration_since(at) >= check) {
                table.moved_elsewhere();
                seen.checked = Some(now);
            }
        }
    }

    /// Stores an answer under the tokens of `look`, without making the caller
    /// wait. It ends on the server when the one in memory ends.
    pub(crate) fn keep_on_server(&self, name: Name, look: Look, out: &Out, until: Instant) {
        let (Some(remote), Some(mut value)) = (self.remote.get(), look.tokens) else { return };
        let left = until.saturating_duration_since(Instant::now()).as_millis();
        let large = match out {
            Out::Json(bytes) => bytes.len() > remote.shared.max_value,
            Out::Cells(_) => false,
        };
        if left == 0 || large || remote.storing.load(Ordering::Relaxed) >= STORES {
            return;
        }
        let before = value.len();
        wire::write(out, &mut value);
        if value.len() - before > remote.shared.max_value {
            return;
        }
        let mut store = cmd("SET");
        store.arg(name.0).arg(value).arg("PX").arg(left as u64);
        let (link, storing): (Link, _) = (remote.shared.link.clone(), Arc::clone(&remote.storing));
        storing.fetch_add(1, Ordering::Relaxed);
        tokio::spawn(async move {
            let _: Option<()> = link.run(&store).await;
            storing.fetch_sub(1, Ordering::Relaxed);
        });
    }
}

#[cfg(test)]
#[path = "remote_tests.rs"]
mod tests;
