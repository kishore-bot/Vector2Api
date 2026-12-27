//! What the module `userdata` asks: the files of the uploads of one user that no
//! handler has taken yet. A finished file belongs to the app and names no user.

use std::sync::Arc;

use v2_sdk::{Call, Error, Work};
use v2_userdata_contract::{Ask, Part, Removed, erase_reply, export_reply, read_args};

use crate::State;
use crate::layout;
use crate::store::Files;
use crate::sweep::{asker, gone_is_fine};

const TABLE: &str = "unfinished uploads";
/// Files that one block of an erase removes.
const BLOCK: usize = 100;

/// The files of the user in the tenant of the call: storage keeps tenants apart,
/// and the folder is a hash of the user.
async fn files(store: &impl Files, ask: &Ask) -> Result<Vec<String>, Error> {
    store.list(&asker(&ask.tenant), &layout::user_folder(&ask.user)).await
}

pub(crate) fn export(call: Call<Arc<State>>) -> Work {
    let state = call.instance().clone();
    let asked = call.args().and_then(|args| read_args(&args));
    Box::pin(async move {
        let rows = files(&state.store, &asked?).await?;
        let rows = rows.iter().map(|path| serde_json::json!({ "file": path }).to_string()).collect();
        Ok(export_reply(vec![Part { table: TABLE.into(), kept: String::new(), rows }], None))
    })
}

pub(crate) fn erase(call: Call<Arc<State>>) -> Work {
    let state = call.instance().clone();
    let asked = call.args().and_then(|args| read_args(&args));
    Box::pin(async move {
        let ask = asked?;
        let found = files(&state.store, &ask).await?;
        let who = asker(&ask.tenant);
        let mut count = 0;
        for path in found.iter().take(BLOCK) {
            gone_is_fine(state.store.delete(&who, path).await)?;
            count += 1;
        }
        let next = (found.len() > BLOCK).then(|| "0:".to_owned());
        Ok(erase_reply(vec![Removed { table: TABLE.into(), count }], next))
    })
}
