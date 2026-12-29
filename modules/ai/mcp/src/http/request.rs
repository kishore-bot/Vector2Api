//! The arguments of the door: `[method, path, query, LIST of [name, value], asker, body]`.

use v2_sdk::{Args, Error};

/// The verified caller, as the engine filled the asker cell.
#[derive(Debug, Default)]
pub(crate) struct Caller<'a> {
    /// The handle of the request, for `engine.call/1`. Never logged.
    pub handle: i64,
    pub permissions: Vec<&'a str>,
}

impl Caller<'_> {
    pub(crate) fn permits(&self, permission: &str) -> bool {
        self.permissions.contains(&permission)
    }
}

#[derive(Debug, Default)]
pub(crate) struct Request<'a> {
    /// The headers that module.toml names, with lowercase names.
    pub headers: Vec<(&'a str, &'a str)>,
    pub caller: Option<Caller<'a>>,
    pub body: &'a [u8],
}

/// A header that was sent more than once, where one value is meant.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Repeated;

impl<'a> Request<'a> {
    pub(crate) fn read(args: Args<'a>) -> Result<Self, Error> {
        let list = args.list(3)?;
        let mut headers = Vec::with_capacity(list.len());
        for at in 0..list.len() {
            let pair = list.list(at)?;
            headers.push((pair.text(0)?, pair.text(1)?));
        }
        let caller = if args.is_null(4) {
            None
        } else {
            let asker = args.list(4)?;
            let names = asker.list(3)?;
            let permissions = (0..names.len()).map(|at| names.text(at)).collect::<Result<_, _>>()?;
            Some(Caller { handle: asker.int(0)?, permissions })
        };
        Ok(Self { headers, caller, body: args.bytes(5)? })
    }

    /// The values of a header.
    pub(crate) fn values(&self, name: &str) -> impl Iterator<Item = &'a str> {
        self.headers.iter().filter(move |(header, _)| *header == name).map(|(_, value)| *value)
    }

    /// The one value of a header, without spaces around it.
    pub(crate) fn header(&self, name: &str) -> Result<Option<&'a str>, Repeated> {
        let mut values = self.values(name);
        let first = values.next().map(str::trim);
        match values.next() {
            None => Ok(first),
            Some(_) => Err(Repeated),
        }
    }
}
