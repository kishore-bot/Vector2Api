//! The services of the module. Arguments of the app start with `[asker, tenant]`.

pub(crate) mod endpoints;
pub(crate) mod inbox;
pub(crate) mod send;
pub(crate) mod senders;
pub(crate) mod start;

use v2_sdk::{Args, Error};

use crate::errors::invalid;

/// The tenant of a call: the one of the verified caller, or the named one where
/// there is no caller, as in a job or a command.
pub(crate) fn tenant(args: Args<'_>) -> Result<String, Error> {
    let caller = if args.is_null(0) { None } else { Some(args.list(0)?.text(1)?.to_owned()) };
    let named = if args.is_null(1) { None } else { Some(args.text(1)?.to_owned()) };
    pick(caller, named)
}

fn pick(caller: Option<String>, named: Option<String>) -> Result<String, Error> {
    let caller = caller.filter(|tenant| !tenant.is_empty());
    match (caller, named) {
        (Some(caller), Some(named)) if caller != named => {
            Err(Error::refused("E_FORBIDDEN", "a request works on its own tenant only; leave tenant out"))
        }
        (Some(tenant), _) | (None, Some(tenant)) if !tenant.is_empty() && tenant.len() <= 255 => Ok(tenant),
        _ => Err(invalid("webhooks: there is no tenant here; pass tenant=...")),
    }
}

#[cfg(test)]
mod tests {
    use super::pick;

    #[test]
    fn a_caller_cannot_name_another_tenant() {
        assert_eq!(pick(Some("a".into()), None).unwrap(), "a");
        assert_eq!(pick(None, Some("b".into())).unwrap(), "b");
        assert!(pick(Some("a".into()), Some("b".into())).is_err());
        assert!(pick(None, None).is_err());
    }
}
