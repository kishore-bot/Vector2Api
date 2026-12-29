//! The `[roles]` section of vector.toml. How often the roles are read is in the
//! code: `StoredRoles(refresh=...)`.

use v2_sdk::{Args, Error, Settings, Val};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Config {
    /// The database entry of the tables; "" is `[db]`.
    pub database: String,
    pub authzen_resource: Option<String>,
}

impl Config {
    pub(crate) fn from_pairs(pairs: Vec<Val>) -> Result<Self, Error> {
        let wrong = || {
            Error::refused("E_VALIDATION", "[roles] accepts database and authzen_resource. The resource needs 1 to 256 bytes of text")
        };
        let mut made = Self::default();
        for pair in pairs {
            let Val::List(pair) = pair else {
                return Err(wrong());
            };
            match pair.as_slice() {
                [Val::Text(key), _] if key == "folder" || key == "flavor" => {}
                [_, Val::Null] => {}
                [Val::Text(key), Val::Text(value)] if key == "database" => made.database.clone_from(value),
                [Val::Text(key), Val::Text(value)] if key == "authzen_resource" && crate::services::authzen::name(value) => {
                    made.authzen_resource = Some(value.clone());
                }
                _ => return Err(wrong()),
            }
        }
        Ok(made)
    }
}

impl Settings for Config {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        match args.to_val() {
            Val::List(pairs) => Self::from_pairs(pairs),
            _ => Err(Error::refused("E_VALIDATION", "[roles] must be a table")),
        }
    }
}
