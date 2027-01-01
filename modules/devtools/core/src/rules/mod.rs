//! The rules, as data: name, level and what to write instead. Each file next to
//! this one looks for one kind of them.

pub mod borders;
pub mod code;
pub mod config;
pub mod files;
pub mod guards;
mod packages;
pub mod risks;
pub mod secrets;
pub mod tests_weakened;

use std::collections::HashMap;
use std::hash::Hash;

use crate::finding::{Level, Rule};
use crate::python::Module;

macro_rules! rules {
    ($($name:ident = $id:literal, $level:ident, $fix:literal;)*) => {
        $(pub const $name: Rule = Rule { id: $id, level: Level::$level, fix: $fix };)*
        /// Every rule, for `rules` of the guard and the context server.
        pub const ALL: &[Rule] = &[$($name),*];
    };
}

rules! {
    SECRET_CODE = "secret.code", Refuse, "Remove it, change the secret, and keep it with `vector2 secrets`";
    SECRET_GUESS = "secret.guess", Ask, "Keep a real one with `vector2 secrets`. A person confirms a made-up one";
    SECRET_FILE = "secret.file", Refuse, "Remove the file from the change and add it to .gitignore";
    SECRET_PLAIN = "secret.plain", Refuse, "Write secrets with `vector2 secrets`, which encrypts them";
    LOG_SECRET = "log.secret", Ask, "Do not log it. Log an id instead";
    PUBLIC = "auth.public", Ask, "Remove public=True, so that a caller must be known";
    ALLOW_REMOVED = "auth.allow_removed", Ask, "Keep allow= with its permission";
    ALLOW_CHANGED = "auth.allow_changed", Ask, "Keep the permission, or have a person confirm the new one";
    GUARD_REMOVED = "auth.guard_removed", Ask, "Keep the @guard or @around on the unit";
    TENANT = "tenant.dropped", Ask, "Keep the tenant, or data of one tenant reaches another";
    TENANT_UNUSED = "tenant.unused", Tell, "Pass the tenant on, or remove the parameter";
    RAISED = "limit.raised", Ask, "Keep the old limit, or make the work cheaper";
    CORS = "cors.opened", Ask, "List only the origins that need it";
    SETTING = "setting.security", Ask, "Keep the old value, or have a person confirm it";
    UNREAD_SETTING = "setting.unread", Ask, "Write valid TOML";
    TLS = "tls.off", Refuse, "Leave the check on. Give the certificate of your own authority instead";
    SQL_PARTS = "sql.assembled", Refuse, "Use a @db function, or a t-string with db.sql, which binds the values";
    SQL_TEXT = "sql.raw", Tell, "A @db function is checked; written SQL is not";
    BORDER_IMPORT = "border.import", Refuse, "Import from the api module of the other feature";
    BORDER_CORE = "border.core", Refuse, "core/ never imports a feature";
    BORDER_MODELS = "border.models", Refuse, "Ask the other feature through its @contract";
    FORBIDDEN = "import.forbidden", Refuse, "Use an allowed module. vector.guard.toml forbids this one";
    EVAL = "unsafe.eval", Refuse, "Never run text as code. Read it into a typed class";
    LOAD = "unsafe.load", Refuse, "This format runs code while it loads. Use JSON and a typed class";
    SHELL = "unsafe.command", Refuse, "Do not start a shell. Give the program and its words as a list";
    PROGRAM = "unsafe.program", Ask, "Use a library, or have a person confirm the program";
    PATH = "unsafe.path", Ask, "A client can name any file. Use the module storage, which keeps names inside its folder";
    URL = "unsafe.url", Ask, "A client can reach inner addresses. Use the module http, which refuses them";
    HIDDEN_WORDS = "auth.hidden", Refuse, "Write the words of the mark out, so that everybody sees public= and allow=";
    SWALLOWED = "error.swallowed", Refuse, "Catch the class you expect, and raise an error of vector2.errors or log it";
    BLOCKS = "async.blocking", Refuse, "This stops every request. Put it in a def with @on(blocking) and await that";
    SHARED = "state.global", Ask, "Each worker has its own copy, and all tenants share it. Use a service, @cached or the database";
    LONG_FUNCTION = "size.function", Tell, "Split it: one function does one thing";
    LONG_FILE = "size.file", Tell, "Split it by what it is about";
    TEST_DELETED = "test.deleted", Ask, "Keep the test and make the code pass it";
    TEST_SKIPPED = "test.skipped", Ask, "Run the test and make the code pass it";
    TEST_WEAKENED = "test.weakened", Ask, "Keep the checks of the test";
    TEST_CONFIG = "test.config", Ask, "Keep the settings of the test run, or have a person confirm them";
    MIGRATION = "migration.edited", Refuse, "Leave committed migrations. Make a new one with `vector2 migrate`";
    DEPENDENCY = "dependency.new", Ask, "Use what the project has, or have a person confirm the package";
    GUARD_FILE = "guard.changed", Ask, "These files say what is checked. A person confirms a change of them";
    AGENT_TEXT = "agent.instructions", Tell, "Check that no rule for agents was taken out";
    LARGE = "file.large", Tell, "A file over 256 KiB is not checked for secrets";
    UNREAD = "file.unread", Ask, "Write valid Python in a file under 256 KiB";
    LINK = "file.link", Ask, "Use a file, not a link";
    HIDDEN = "file.hidden", Ask, "Undo `git update-index --assume-unchanged` or `--skip-worktree`";
    OUTSIDE = "scope.outside", Refuse, "Undo it, or ask the person to widen the task";
    POLICY = "guard.rules", Ask, "Fix vector.guard.toml";
}

/// One changed Python file, before and after.
pub struct Python {
    pub path: String,
    pub before: Module,
    pub after: Module,
    /// The old side of declarations that came here from other files.
    pub moved: Vec<crate::python::Decl>,
}

impl Python {
    /// Test files may look inside features and may hold made-up values.
    pub fn is_test(&self) -> bool {
        is_test(&self.path)
    }
}

pub fn is_test(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.ends_with(".py")
        && (name.starts_with("test_")
            || name.ends_with("_test.py")
            || name == "conftest.py"
            || test_folder(path))
}

/// A folder `tests` of the path. Directly under `features/` it is a feature of
/// that name, and its code is the app's.
fn test_folder(path: &str) -> bool {
    let parts: Vec<&str> = path.split('/').collect();
    let feature = |at: usize| at > 0 && parts[at - 1] == "features";
    parts.iter().enumerate().any(|(at, part)| *part == "tests" && !feature(at))
}

/// The items of `after` that `before` does not have, counted: two equal ones
/// after one before give one.
pub fn added<'a, T, K: Eq + Hash>(before: &[T], after: &'a [T], key: impl Fn(&T) -> K) -> Vec<&'a T> {
    let mut left: HashMap<K, usize> = HashMap::new();
    for item in before {
        *left.entry(key(item)).or_default() += 1;
    }
    after
        .iter()
        .filter(|item| match left.get_mut(&key(item)) {
            Some(count) if *count > 0 => {
                *count -= 1;
                false
            }
            _ => true,
        })
        .collect()
}
