//! The arguments of a module route: `[method, path, query, headers, asker, body]`.

use v2_sdk::{Args, Error};

use crate::secret::Secret;

/// The caller that the engine verified.
pub(crate) struct Asker<'a> {
    pub(crate) tenant: &'a str,
    pub(crate) user: &'a str,
    pub(crate) permissions: Vec<String>,
    /// A credential with a cap. `true` also when the engine does not say.
    pub(crate) limited: bool,
}

pub(crate) struct Request<'a> {
    pub(crate) method: &'a str,
    pub(crate) path: &'a str,
    pub(crate) query: &'a str,
    pub(crate) origin: Option<&'a str>,
    /// Two `origin` headers: refused.
    pub(crate) two_origins: bool,
    pub(crate) content_type: Option<&'a str>,
    pub(crate) refresh_cookie: Option<Secret>,
    /// From the engine (`client:address`), never from a header of the client.
    pub(crate) address: Option<String>,
    /// The thumbprint of the DPoP proof that the engine checked (`dpop:jkt`).
    pub(crate) proven: Option<&'a str>,
    pub(crate) asker: Option<Asker<'a>>,
    pub(crate) body: &'a [u8],
}

/// The asker cell: NULL, or `[handle, tenant, user, permissions, limited]`.
pub(crate) fn asker<'a>(args: Args<'a>, index: usize) -> Result<Option<Asker<'a>>, Error> {
    if args.is_null(index) {
        return Ok(None);
    }
    let cell = args.list(index)?;
    let names = cell.list(3)?;
    let permissions = (0..names.len()).map(|i| names.text(i).map(str::to_owned)).collect::<Result<_, _>>()?;
    Ok(Some(Asker {
        tenant: cell.text(1)?,
        user: cell.text(2)?,
        permissions,
        limited: cell.bool(4).unwrap_or(true),
    }))
}

impl<'a> Request<'a> {
    pub(crate) fn read(args: Args<'a>) -> Result<Self, Error> {
        let mut request = Self {
            method: args.text(0)?,
            path: args.text(1)?,
            query: args.text(2)?,
            origin: None,
            two_origins: false,
            content_type: None,
            refresh_cookie: None,
            address: None,
            proven: None,
            asker: asker(args, 4)?,
            body: if args.is_null(5) { &[] } else { args.bytes(5)? },
        };
        let headers = args.list(3)?;
        for at in 0..headers.len() {
            let pair = headers.list(at)?;
            let (name, value) = (pair.text(0)?, pair.text(1)?);
            match name {
                "origin" => {
                    request.two_origins |= request.origin.is_some();
                    request.origin = Some(value);
                }
                "content-type" => request.content_type = Some(value),
                "cookie:__Host-refresh" => request.refresh_cookie = Some(Secret::new(value.to_owned())),
                "dpop:jkt" => request.proven = Some(value),
                "client:address" => request.address = crate::flows::gate::address_key(value),
                _ => {}
            }
        }
        Ok(request)
    }

    /// The value of `?name=`. Ids are letters and digits, so nothing is decoded.
    pub(crate) fn query_value(&self, name: &str) -> Option<&'a str> {
        let query: &'a str = self.query;
        query.split('&').filter_map(|part| part.split_once('=')).find(|(k, _)| *k == name).map(|(_, v)| v)
    }
}
