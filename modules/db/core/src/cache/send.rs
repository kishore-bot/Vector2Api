//! What the server is told of writes: a mark before the commit, then a new token
//! and a message. What could not be sent stays owed, one entry for each table,
//! and while it is owed this worker does not read the table from the server.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, PoisonError, Weak};
use std::time::Duration;

use futures_util::StreamExt;
use v2_valkey::redis::cmd;

use crate::cache::remote::{Remote, KEPT_MS};
use crate::cache::tables::{Table, Writes};
use crate::cache::Cache;

/// The most marks of one table that are taken away; the others run out.
const MARKS: usize = 1000;
/// Added to the statement limit: how long a mark stands.
const SPARE: Duration = Duration::from_secs(5);
/// How often what is owed is sent again.
const AGAIN: Duration = Duration::from_millis(500);

/// New tokens, and takes the marks away. KEYS: token and mark of each table.
/// ARGV: the life of a token, the message, its channel, a new token, then for
/// each table: how long it stays marked, the number of marks and the marks.
const TELL: &str = "local t=redis.call('TIME') local now=t[1]*1000+math.floor(t[2]/1000) \
    local at=5 \
    for i=1,#KEYS/2 do \
      local v,w=KEYS[2*i-1],KEYS[2*i] \
      local hold,n=tonumber(ARGV[at]),tonumber(ARGV[at+1]) at=at+2 \
      for j=1,n do redis.call('ZREM',w,ARGV[at]) at=at+1 end \
      redis.call('SET',v,ARGV[4],'PX',ARGV[1]) \
      if hold>0 then redis.call('ZADD',w,now+hold,'h'..ARGV[4]) redis.call('PEXPIRE',w,ARGV[1]) end \
    end \
    redis.call('PUBLISH',ARGV[3],ARGV[2]) \
    return 1";

/// KEYS: the marks. ARGV: the mark, how long it stands, the life of the key.
const MARK: &str = "local t=redis.call('TIME') local now=t[1]*1000+math.floor(t[2]/1000) \
    for i=1,#KEYS do redis.call('ZADD',KEYS[i],now+ARGV[2],ARGV[1]) redis.call('PEXPIRE',KEYS[i],ARGV[3]) end \
    return 1";

#[derive(Default)]
pub(super) struct Due {
    tables: HashMap<Arc<str>, One>,
    /// Personal data was erased: the kept answers are removed, not only unused.
    purge: bool,
}

struct One {
    table: Arc<Table>,
    marks: Vec<u64>,
    /// The end of its commit is not known: it stays marked this long.
    hold: Duration,
}

impl Due {
    fn is_empty(&self) -> bool {
        self.tables.is_empty() && !self.purge
    }

    fn add(&mut self, table: Arc<Table>, marks: &[u64], hold: Duration) {
        table.owed.store(true, Ordering::SeqCst);
        let one = self.tables.entry(Arc::clone(&table.name)).or_insert_with(|| One {
            table,
            marks: Vec::new(),
            hold: Duration::ZERO,
        });
        let room = MARKS.saturating_sub(one.marks.len());
        one.marks.extend(marks.iter().take(room));
        one.hold = one.hold.max(hold);
    }
}

impl Cache {
    /// A write ended. `unsure` is how long it may still arrive.
    pub(super) fn owe(&self, tables: &[Arc<Table>], unsure: Option<Duration>, mark: u64) {
        let Some(remote) = self.remote.get() else { return };
        let mut due = remote.due.lock().unwrap_or_else(PoisonError::into_inner);
        // The mark of an unsure write stays: it runs out on the server.
        let marks: &[u64] = if unsure.is_none() && mark != 0 { &[mark] } else { &[] };
        for table in tables {
            due.add(Arc::clone(table), marks, unsure.map_or(Duration::ZERO, |lasts| lasts + SPARE));
        }
    }

    /// Before a commit: other workers keep and give nothing of these tables
    /// until the write has ended, also when this worker dies in between.
    pub(crate) async fn mark(&self, writes: &mut Writes) {
        let Some(remote) = self.remote.get() else { return };
        let tables = writes.tables();
        if tables.is_empty() {
            return;
        }
        writes.mark = remote.marks.fetch_add(1, Ordering::Relaxed);
        let mut mark = cmd("EVAL");
        mark.arg(MARK).arg(tables.len());
        for table in &tables {
            mark.arg(format!("{}:w:{}", remote.space, table.name));
        }
        mark.arg(writes.mark).arg(millis(self.unsure + SPARE)).arg(KEPT_MS);
        let _: Option<i64> = remote.shared.link.run(&mark).await;
    }

    /// Tells the server what is owed. A call that wrote waits for this before it
    /// answers.
    pub(crate) async fn send(self: &Arc<Self>) {
        let Some(remote) = self.remote.get() else { return };
        self.start(remote);
        let waiting = !remote.due.lock().unwrap_or_else(PoisonError::into_inner).is_empty();
        // Nothing owed and nothing under way.
        if !waiting && remote.sending.try_lock().is_ok() {
            return;
        }
        // A task of its own: a caller that goes away must not lose what was taken.
        let cache = Arc::clone(self);
        let _ = tokio::spawn(async move { cache.send_now().await }).await;
    }

    async fn send_now(&self) {
        let Some(remote) = self.remote.get() else { return };
        let _one = remote.sending.lock().await;
        let (tables, purge) = {
            let mut due = remote.due.lock().unwrap_or_else(PoisonError::into_inner);
            (std::mem::take(&mut due.tables), std::mem::take(&mut due.purge))
        };
        let told = tables.is_empty() || tell(remote, &tables).await;
        let purged = !purge || (told && remove_answers(remote).await);
        let mut due = remote.due.lock().unwrap_or_else(PoisonError::into_inner);
        due.purge |= !purged;
        for (name, one) in tables {
            if !told {
                due.add(one.table, &one.marks, one.hold);
            } else if !due.tables.contains_key(&name) {
                one.table.owed.store(false, Ordering::SeqCst);
            }
        }
    }

    /// Removes the kept answers of this database from the server.
    pub(crate) async fn purge(self: &Arc<Self>) {
        if let Some(remote) = self.remote.get() {
            remote.due.lock().unwrap_or_else(PoisonError::into_inner).purge = true;
            self.send().await;
        }
    }

    /// The two tasks of an entry, at its first call: one sends what is owed, one
    /// hears of the writes of others.
    pub(super) fn start(self: &Arc<Self>, remote: &Remote) {
        if remote.started.load(Ordering::Relaxed) || remote.started.swap(true, Ordering::Relaxed) {
            return;
        }
        tokio::spawn(send_again(Arc::downgrade(self)));
        tokio::spawn(hear(Arc::downgrade(self), format!("{}:c", remote.space)));
    }
}

fn millis(length: Duration) -> u64 {
    u64::try_from(length.as_millis()).unwrap_or(u64::MAX)
}

async fn tell(remote: &Remote, tables: &HashMap<Arc<str>, One>) -> bool {
    let mut new = [0; 16];
    if getrandom::fill(&mut new).is_err() {
        return false;
    }
    let mut tell = cmd("EVAL");
    tell.arg(TELL).arg(2 * tables.len());
    for name in tables.keys() {
        tell.arg(format!("{}:v:{name}", remote.space)).arg(format!("{}:w:{name}", remote.space));
    }
    let names: Vec<&str> = tables.keys().map(|name| &**name).collect();
    tell.arg(KEPT_MS).arg(names.join("\n")).arg(format!("{}:c", remote.space)).arg(&new[..]);
    for one in tables.values() {
        tell.arg(millis(one.hold)).arg(one.marks.len());
        for mark in &one.marks {
            tell.arg(mark);
        }
    }
    remote.shared.link.run::<i64>(&tell).await.is_some()
}

async fn remove_answers(remote: &Remote) -> bool {
    // A prefix has no character that a pattern reads; an entry and a database neither.
    let pattern = format!("{}*", remote.answers);
    let mut cursor = 0_u64;
    loop {
        let mut scan = cmd("SCAN");
        scan.arg(cursor).arg("MATCH").arg(&pattern).arg("COUNT").arg(500);
        let Some((next, keys)) = remote.shared.link.run::<(u64, Vec<String>)>(&scan).await else { return false };
        if !keys.is_empty() {
            let mut unlink = cmd("UNLINK");
            unlink.arg(keys);
            if remote.shared.link.run::<i64>(&unlink).await.is_none() {
                return false;
            }
        }
        if next == 0 {
            return true;
        }
        cursor = next;
    }
}

/// Sends what a cancelled call or an outage left.
async fn send_again(cache: Weak<Cache>) {
    loop {
        tokio::time::sleep(AGAIN).await;
        let Some(cache) = cache.upgrade() else { break };
        cache.send().await;
    }
}

/// A message only makes a worker ask sooner: nothing is taken from its words.
async fn hear(cache: Weak<Cache>, channel: String) {
    let heard = AtomicBool::new(false);
    loop {
        let Some(link) = cache.upgrade().and_then(|cache| cache.remote.get().map(|remote| remote.shared.link.clone()))
        else {
            break;
        };
        if let Some(mut pubsub) = link.listen(&channel).await {
            // What was written while nothing listened is asked for now.
            if heard.swap(true, Ordering::Relaxed)
                && let Some(cache) = cache.upgrade()
            {
                forget(&cache.tables.every());
            }
            let mut messages = pubsub.on_message();
            while let Some(message) = messages.next().await {
                let Some(cache) = cache.upgrade() else { return };
                if let Ok(names) = message.get_payload::<String>() {
                    forget(&cache.tables.named(&names));
                }
            }
        }
        tokio::time::sleep(AGAIN * 2).await;
    }
}

fn forget(tables: &[Arc<Table>]) {
    for table in tables {
        table.forget();
    }
}
