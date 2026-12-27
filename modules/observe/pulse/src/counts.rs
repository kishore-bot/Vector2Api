//! The hits, misses and fallbacks of the shared cache of this worker, from the
//! database modules.

use v2_sdk::{AsyncHost, Reply, Val};

use crate::State;

/// None when no database module has `[cache]`.
pub(crate) async fn cache(state: &State, modules: &AsyncHost) -> Option<[u64; 3]> {
    let entries = crate::ready::entries(state.engine).await?;
    let mut asked = Vec::new();
    let mut sum: Option<[u64; 3]> = None;
    for entry in entries {
        let Some(database) = state.host.find("db.cache_counts/1", &entry) else { continue };
        // One module holds the counts of all its entries.
        if asked.contains(&database) {
            continue;
        }
        asked.push(database);
        let Ok(Reply::Value(Val::List(counts))) = modules.ask(database, Val::list([])).await else { continue };
        let [Val::Int(hits), Val::Int(misses), Val::Int(fallbacks)] = counts[..] else { continue };
        let all = sum.get_or_insert([0; 3]);
        for (total, one) in all.iter_mut().zip([hits, misses, fallbacks]) {
            *total += u64::try_from(one).unwrap_or(0);
        }
    }
    sum
}
