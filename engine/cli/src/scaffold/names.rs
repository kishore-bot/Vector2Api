//! Which names `new`, `new feature` and `split` take. A name goes into file
//! names, TOML and Python code, so only small ASCII letters, digits and one
//! joiner between them pass; nothing that could write code gets through.

/// The names that Python has taken, asked from the running Python.
#[derive(Debug, Clone, Default)]
pub struct Taken {
    /// Keywords and soft keywords.
    pub keywords: Vec<String>,
    /// `sys.stdlib_module_names`
    pub library: Vec<String>,
    /// `dir(builtins)`
    pub builtins: Vec<String>,
}

/// Names that an app or the engine use themselves.
const APP_WORDS: [&str; 17] = [
    "api", "app", "conftest", "core", "feature", "features", "models", "plans", "query", "repo",
    "service", "test", "tests", "unit", "vector", "vector2", "command",
];

const LONGEST: usize = 40;

fn plain(name: &str, joiners: &[char]) -> bool {
    let joined = |c: char| joiners.contains(&c);
    name.len() <= LONGEST
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && !name.ends_with(joined)
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || joined(c))
        && !name.chars().zip(name.chars().skip(1)).any(|(a, b)| joined(a) && joined(b))
}

fn not_taken(name: &str, taken: &Taken) -> Result<(), String> {
    let found = |list: &[String]| list.iter().any(|one| one == name);
    let why = if found(&taken.keywords) {
        "a word of Python"
    } else if found(&taken.library) {
        "a module of Python's standard library"
    } else if found(&taken.builtins) {
        "a built-in name of Python"
    } else if name == "vector2" || name == "vector2api" {
        "the name of the engine"
    } else {
        return Ok(());
    };
    Err(format!("{name} is {why}. Choose another name. Nothing was changed"))
}

/// The name of a new app and of its folder.
///
/// # Errors
/// Not a plain name, or one that is taken.
pub fn check_project(name: &str, taken: &Taken) -> Result<(), String> {
    if !plain(name, &['_', '-']) {
        return Err(format!(
            "{name:?} is no name for an app. Use small letters, digits, _ and -, start with a \
             letter, at most {LONGEST}. It is a folder here, not a path. Nothing was changed"
        ));
    }
    not_taken(&name.replace('-', "_"), taken)
}

/// The name of a feature: a Python package under `features/`.
///
/// # Errors
/// Not a plain name, or one that is taken.
pub fn check_feature(name: &str, taken: &Taken) -> Result<(), String> {
    if !plain(name, &['_']) {
        return Err(format!(
            "{name:?} is no name for a feature. Use small letters, digits and _, start with a \
             letter, at most {LONGEST}. Nothing was changed"
        ));
    }
    if APP_WORDS.contains(&name) || name.starts_with("test_") || name.ends_with("_test") {
        return Err(format!(
            "{name} has a meaning of its own in an app. Choose another name. Nothing was changed"
        ));
    }
    not_taken(name, taken)?;
    let class = class_name(name);
    if taken.keywords.contains(&class) {
        return Err(format!("{name} would make the class {class}. Choose another name"));
    }
    Ok(())
}

/// `order_items` -> `OrderItems`
pub(super) fn class_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for word in name.split('_') {
        let mut letters = word.chars();
        if let Some(first) = letters.next() {
            out.push(first.to_ascii_uppercase());
            out.extend(letters);
        }
    }
    out
}
