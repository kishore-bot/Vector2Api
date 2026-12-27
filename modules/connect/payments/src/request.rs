//! The arguments of the step before a handler:
//! `[handler, options, method, path, query, headers, asker, body]`.

use v2_sdk::{Args, Error};

use crate::errors::odd;
use crate::wire::{MANDATE, REPEAT, SIGNATURE};
use crate::work::{Caller, Method};

#[derive(Debug, Default)]
pub(crate) struct Request {
    /// The handler, `Unit.method`.
    pub(crate) call: String,
    /// The request line, `POST /path?query`.
    pub(crate) target: String,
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
    /// The request and the price that the mark of its handler names.
    pub(crate) fn read(args: Args<'_>, decimals: u32) -> Result<(Self, Method), Error> {
        let mut made = Self { call: args.text(0)?.to_owned(), ..Self::default() };
        let options = args.list(1)?;
        let (mut price, mut allow) = ("", "");
        for at in 0..options.len() {
            let pair = options.list(at)?;
            match pair.text(0)? {
                "price" => price = pair.text(1)?,
                "allow" => allow = pair.text(1)?,
                _ => {}
            }
        }
        let Some(method) = Method::of(price, allow, decimals) else { return Err(odd("the @paid options")) };
        let query = args.text(4)?;
        let mark = if query.is_empty() { "" } else { "?" };
        made.target = format!("{} {}{mark}{query}", args.text(2)?, args.text(3)?);
        let headers = args.list(5)?;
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
        if !args.is_null(6) {
            // [handle, tenant, user, permissions, limited]
            let asker = args.list(6)?;
            let names = asker.list(3)?;
            made.caller = Some(Caller {
                tenant: asker.text(1)?.to_owned(),
                user: asker.text(2)?.to_owned(),
                permissions: (0..names.len()).map(|at| names.text(at).map(str::to_owned)).collect::<Result<_, _>>()?,
            });
        }
        if !args.is_null(7) {
            made.body = args.bytes(7)?.to_vec();
        }
        Ok((made, method))
    }

    /// The path that the terms name.
    pub(crate) fn url(&self) -> &str {
        self.target.split_once(' ').map_or("/", |(_, url)| url)
    }
}
