//! The arguments of the route: `[method, path, query, headers, asker, body]`.

use v2_sdk::{Args, Error};

use crate::wire::{MANDATE, REPEAT, SIGNATURE};
use crate::work::Caller;

#[derive(Debug, Default)]
pub(crate) struct Request {
    pub(crate) call: String,
    pub(crate) signature: Option<String>,
    pub(crate) mandate: Option<String>,
    /// A secret of the client, which proves later that a repeat is its own.
    pub(crate) key: Option<String>,
    /// A payment header came twice.
    pub(crate) twice: bool,
    pub(crate) caller: Option<Caller>,
    pub(crate) body: Vec<u8>,
}

impl Request {
    pub(crate) fn read(args: Args<'_>) -> Result<Self, Error> {
        let query = args.text(2)?;
        let call = query.split('&').find_map(|part| part.strip_prefix("call=")).unwrap_or("");
        let mut made = Self { call: call.to_owned(), ..Self::default() };
        let headers = args.list(3)?;
        for at in 0..headers.len() {
            let pair = headers.list(at)?;
            let slot = match pair.text(0)? {
                SIGNATURE => &mut made.signature,
                MANDATE => &mut made.mandate,
                REPEAT => &mut made.key,
                _ => continue,
            };
            made.twice |= slot.replace(pair.text(1)?.trim().to_owned()).is_some();
        }
        if !args.is_null(4) {
            // [handle, tenant, user, permissions, limited]
            let asker = args.list(4)?;
            let names = asker.list(3)?;
            made.caller = Some(Caller {
                tenant: asker.text(1)?.to_owned(),
                user: asker.text(2)?.to_owned(),
                permissions: (0..names.len()).map(|at| names.text(at).map(str::to_owned)).collect::<Result<_, _>>()?,
                limited: asker.bool(4)?,
            });
        }
        if !args.is_null(5) {
            made.body = args.bytes(5)?.to_vec();
        }
        if made.body.is_empty() {
            made.body = b"{}".to_vec();
        }
        Ok(made)
    }
}
