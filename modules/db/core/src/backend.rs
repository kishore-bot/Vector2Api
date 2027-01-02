//! What a database module gives: its name, its settings and how it opens one
//! driver. A module is then one line: `export_db!(Module, Backend)`.

use std::future::Future;

use crate::driver::Driver;
use crate::fixed::DdlStep;
use crate::model::Catalog;

/// A command that failed. `shown` may go to the client. `detail` is database text:
/// it goes to the log of the host only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandError {
    pub shown: String,
    pub detail: Option<String>,
}

impl CommandError {
    /// A failure whose text may be shown to the client.
    #[must_use]
    pub fn shown(text: impl Into<String>) -> Self {
        Self { shown: text.into(), detail: None }
    }
}

/// A database module, for example `postgres`. The SDK calls the functions of
/// this trait through the macro [`export_db`]; the module author writes no `unsafe`.
pub trait Backend: Send + Sync + 'static {
    /// The settings of the module, read from `vector.toml` by the engine.
    type Settings: v2_sdk::Settings + Send + Sync + 'static;
    /// What one settings entry talks to.
    type Driver: Driver;
    /// The install name, for example `postgres`.
    const NAME: &'static str;
    /// The version of the module. It is shown in the log.
    const RELEASE: &'static str;
    /// Whether `@command(once=True)` works: a second claim of a key waits for
    /// the first transaction.
    const ONCE: bool = true;

    /// Checks the settings without opening anything, so `vector2 check` may call it.
    ///
    /// # Errors
    /// A setting is wrong. The message says what to change.
    fn check(_settings: &Self::Settings) -> Result<(), v2_sdk::Error> {
        Ok(())
    }

    /// `encryption_key` and `old_encryption_keys` of one entry, when it has a key.
    fn encryption_keys(settings: &Self::Settings, entry: &str) -> Option<(String, Option<String>)>;

    /// `cache_bytes` of one entry, when it names it ([`crate::cache::setting`]).
    fn cache_bytes(settings: &Self::Settings, entry: &str) -> Option<String>;

    /// Makes the driver of one settings entry. `entry` is `""` for the default one.
    /// It must not block: it answers at once, and the connections open later.
    ///
    /// # Errors
    /// The entry cannot be used. The message says what to change.
    fn open(settings: &Self::Settings, entry: &str) -> Result<Self::Driver, v2_sdk::Error>;

    /// Opens an entry that keeps a host for background notices.
    fn open_for_host(
        settings: &Self::Settings, entry: &str, _host: v2_sdk::Host,
    ) -> Result<Self::Driver, v2_sdk::Error> {
        Self::open(settings, entry)
    }

    /// Makes (`step` = `create`) or drops (`drop`) the database `name` for one
    /// test of the entry. Only the module `testing` asks.
    ///
    /// # Errors
    /// The database has no such thing, or the server refuses.
    fn test_database(
        _settings: &Self::Settings, _step: &str, _entry: &str, _name: &str, _flavor: &str,
    ) -> impl Future<Output = Result<(), v2_sdk::Error>> {
        std::future::ready(Err(v2_sdk::Error::failed("not_here", "this database has no database for each test")))
    }

    /// Entries whose runtime role and schema must be checked before serving.
    fn ready_entries(_settings: &Self::Settings) -> Vec<String> {
        Vec::new()
    }

    /// `steps` are the ones of `own_steps`.
    fn ready(
        _settings: &Self::Settings, _entry: &str, _catalog: &Catalog, _steps: &[DdlStep],
    ) -> impl Future<Output = Result<(), v2_sdk::Error>> {
        std::future::ready(Ok(()))
    }

    /// Schema steps for the models of the app, `catalog`, for example policies.
    ///
    /// # Errors
    /// A model cannot have the step. The message says what to change.
    fn own_steps(_settings: &Self::Settings, _entry: &str, _catalog: &Catalog) -> Result<Vec<DdlStep>, v2_sdk::Error> {
        Ok(Vec::new())
    }

    /// Runs a `db` command for one entry: `words` and `flavor` as the engine gives
    /// them, `folder` is the project folder. Answers the exit code and the text.
    /// The module gives no database command unless it overrides this.
    fn command(
        _settings: &Self::Settings,
        _entry: &str,
        _catalog: &Catalog,
        _folder: &str,
        _words: Vec<String>,
        _flavor: &str,
    ) -> impl Future<Output = Result<(i64, String), CommandError>> {
        std::future::ready(Err(CommandError::shown("this database has no migrations yet")))
    }

    /// Whether `db.fixed/1` works: PostgreSQL only. A module that says so also
    /// overrides `command_with_ddl`.
    const FIXED_SQL: bool = false;
    /// Whether `Model(audit=True)` can be kept: by triggers of PostgreSQL.
    const AUDIT: bool = false;
    /// Whether a remove looks at [`Driver::referring`]: a database without links of
    /// its own, MongoDB.
    const REFERS: bool = false;

    /// The same for an entry whose modules bring schema steps with their fixed
    /// SQL (`db.fixed/1`). A module that applies them overrides this; without it
    /// the command is refused when there are steps, so none is left out in silence.
    fn command_with_ddl(
        settings: &Self::Settings,
        entry: &str,
        catalog: &Catalog,
        ddl: &[DdlStep],
        folder: &str,
        words: Vec<String>,
        flavor: &str,
    ) -> impl Future<Output = Result<(i64, String), CommandError>> {
        async move {
            let Some(first) = ddl.first() else {
                return Self::command(settings, entry, catalog, folder, words, flavor).await;
            };
            Err(CommandError::shown(format!(
                "the module {} needs its own schema step \"{}\" (db.fixed), and this database command cannot apply it yet",
                first.owner, first.name
            )))
        }
    }
}

/// Exports a database module: a struct named `$module` for the SDK, and the
/// symbol that the engine looks for. `$backend` is the type that implements
/// [`Backend`].
///
/// ```ignore
/// v2_db::export_db!(PostgresModule, PostgresBackend);
/// ```
///
/// Behind a `;` stand the two services of `lock=`, for a database that has a lock
/// that ends with the transaction.
#[macro_export]
macro_rules! export_db {
    ($module:ident, $backend:ty $(, $ready:literal $(, $test:literal)?)? $(; $begin_locked:literal, $run_locked:literal)?) => {
        /// The module, as the SDK sees it.
        pub struct $module;

        impl $crate::sdk::Module for $module {
            type Settings = <$backend as $crate::Backend>::Settings;
            type Instance = $crate::glue::Glue<$backend>;
            const NAME: &'static str = <$backend as $crate::Backend>::NAME;
            const RELEASE: &'static str = <$backend as $crate::Backend>::RELEASE;
            const SERVICES: &'static [$crate::sdk::Service<$crate::glue::Glue<$backend>>] = &[
                $crate::sdk::Service::now("db.load/1", $crate::services::load::<$backend>),
                $crate::sdk::Service::now("db.fixed/1", $crate::services::fixed::<$backend>),
                $crate::sdk::Service::now("db.cache/1", $crate::services::cache::<$backend>),
                $crate::sdk::Service::now("db.cache_counts/1", $crate::services::cache_counts::<$backend>),
                $crate::sdk::Service::later("db.run/1", $crate::services::run::<$backend>),
                $crate::sdk::Service::later("db.begin/1", $crate::services::begin::<$backend>),
                $crate::sdk::Service::later("db.first/1", $crate::services::first::<$backend>),
                $($crate::sdk::Service::later($begin_locked, $crate::services::begin_locked::<$backend>),
                    $crate::sdk::Service::later($run_locked, $crate::services::run_locked::<$backend>),)?
                $crate::sdk::Service::later("db.end/1", $crate::services::end::<$backend>),
                $crate::sdk::Service::later("db.alive/1", $crate::services::alive::<$backend>),
                $($crate::sdk::Service::later($ready, $crate::services::ready::<$backend>),
                    $($crate::sdk::Service::later($test, $crate::services::test_database::<$backend>),)?)?
                $crate::sdk::Service::later("db.command/1", $crate::services::command::<$backend>),
                $crate::sdk::Service::later("db.person_export/1", $crate::services::person_export::<$backend>),
                $crate::sdk::Service::later("db.person_erase/1", $crate::services::person_erase::<$backend>),
                $crate::sdk::Service::later("db.person_notes/1", $crate::services::person_notes::<$backend>),
            ];

            fn check(settings: &Self::Settings) -> Result<(), $crate::sdk::Error> {
                <$backend as $crate::Backend>::check(settings)
            }

            fn open(
                settings: Self::Settings,
                host: &$crate::sdk::Host,
            ) -> Result<Self::Instance, $crate::sdk::Error> {
                Ok($crate::glue::Glue::new(settings, *host))
            }
        }

        $crate::sdk::export_module!($module);
    };
}
