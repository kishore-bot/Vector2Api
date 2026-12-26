//! The arguments of a web path: `[method, path, query, LIST of [name, value],
//! asker, body]`. The engine gives a cookie as the header `cookie:NAME`.

use v2_sdk::{Args, Error};

use super::form::decode_query;

pub(crate) struct Request {
    pub(crate) query: Vec<(String, String)>,
    /// `None`: the query cannot be read.
    pub(crate) readable: bool,
    pub(crate) headers: Vec<(String, String)>,
}

impl Request {
    pub(crate) fn read(args: Args<'_>) -> Result<Self, Error> {
        let query = decode_query(args.text(2)?);
        let list = args.list(3)?;
        let headers = (0..list.len())
            .map(|at| {
                let pair = list.list(at)?;
                Ok((pair.text(0)?.to_owned(), pair.text(1)?.to_owned()))
            })
            .collect::<Result<_, Error>>()?;
        Ok(Self { readable: query.is_some(), query: query.unwrap_or_default(), headers })
    }

    pub(crate) fn param(&self, name: &str) -> Option<&str> {
        self.query.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
    }

    /// The address of the client (`client = true` in module.toml).
    pub(crate) fn address(&self) -> &str {
        self.header("client:address").unwrap_or_default()
    }

    /// The one value of a header. `None` also when it comes twice.
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        let mut values = self.headers.iter().filter(|(key, _)| key == name);
        let first = values.next()?;
        values.next().is_none().then_some(first.1.as_str())
    }
}
