//! What the routes and the app do, over the store. No web and no cells here.

pub(crate) mod admin;
pub(crate) mod api_keys;
pub(crate) mod ended;
pub(crate) mod gate;
pub(crate) mod notices;
pub(crate) mod outside;
pub(crate) mod passkeys;
pub(crate) mod reset;
pub(crate) mod rotate;
pub(crate) mod session;
pub(crate) mod sign_in;
pub(crate) mod sign_up;
pub(crate) mod two_step;

use crate::fault::Fault;
use crate::state::State;
use crate::store::Account;

/// The verified caller of a request.
#[derive(Debug, Clone)]
pub(crate) struct Caller {
    pub(crate) tenant: String,
    pub(crate) user: String,
    /// The credential had a cap (an API key, a token of another program), or the engine did not say.
    pub(crate) limited: bool,
    /// What the request may do.
    pub(crate) permissions: Vec<String>,
}

/// The one check for everything that belongs to the full account: log out
/// everywhere, password, keys, passkeys, two steps and deleting.
pub(crate) fn full_account(caller: &Caller) -> Result<(), Fault> {
    if caller.limited {
        return Err(Fault::Forbidden("An API key or another program cannot do this. Log in."));
    }
    Ok(())
}

/// The account of the caller, as it is now.
pub(crate) async fn own(state: &State, caller: &Caller) -> Result<Account, Fault> {
    let account = state.store.account(&caller.user).await?;
    account.filter(|a| a.active() && a.tenant == caller.tenant).ok_or(Fault::Unauthorized)
}
