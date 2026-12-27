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
const APP_WORDS: [&str; 19] = [
    "api", "app", "conftest", "core", "dto", "feature", "features", "model", "models", "plans",
    "query", "repo", "service", "test", "tests", "unit", "vector", "vector2", "command",
];

/// Names that the made files import. A class of the feature may not hide one.
const IMPORTED: [&str; 14] = [
    "Annotated", "Caller", "Created", "Decimal", "Feature", "MaxLen", "MinLen", "Model",
    "NoContent", "NotFound", "Pattern", "Range", "Invalid", "UUID",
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
    if taken.keywords.contains(&class) || IMPORTED.contains(&class.as_str()) {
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

/// The names that a feature gives its classes.
pub(super) struct Names {
    /// The unit, `Orders`.
    pub unit: String,
    /// One of them, as in `NewOrder` and `OrderOut`.
    pub one: String,
    /// The table class: `one`, or `one` + `Row` where that is another class.
    pub row: String,
    /// `order item`, for messages.
    pub words: String,
    /// `ORDER_ITEM`, for the error code.
    pub code: String,
}

impl Names {
    pub fn of(feature: &str) -> Self {
        let single = singular(feature);
        let unit = class_name(feature);
        let one = class_name(&single);
        let row = match one == unit || IMPORTED.contains(&one.as_str()) || one == "Page" {
            true => format!("{one}Row"),
            false => one.clone(),
        };
        Self {
            words: single.replace('_', " "),
            code: single.to_ascii_uppercase(),
            unit,
            one,
            row,
        }
    }
}

/// English enough for a class name: `categories` -> `category`, `boxes` -> `box`.
fn singular(name: &str) -> String {
    let cut = |count: usize| name[..name.len() - count].to_owned();
    let ends = |all: &[&str]| all.iter().any(|end| name.ends_with(end));
    // Their `ies` is no `y`, and `series` is one and many.
    if ends(&["movies", "cookies"]) {
        cut(1)
    } else if name.len() < 3 || ends(&["ss", "us", "is", "news", "series"]) {
        name.to_owned()
    } else if name.len() > 4 && name.ends_with("ies") {
        format!("{}y", cut(3))
    } else if ends(&["sses", "xes", "ches", "shes", "atuses"]) {
        cut(2)
    } else if name.ends_with('s') {
        cut(1)
    } else {
        name.to_owned()
    }
}

/// The table name that the module `db` gives the class (`model.py`, `_plural`).
pub(super) fn plural(class: &str) -> String {
    let mut words = String::with_capacity(class.len() + 4);
    let letters: Vec<char> = class.chars().collect();
    for (at, letter) in letters.iter().enumerate() {
        let before = at.checked_sub(1).map(|at| letters[at]);
        let joins = letter.is_ascii_uppercase()
            && before.is_some_and(|one| {
                one.is_ascii_lowercase()
                    || one.is_ascii_digit()
                    || one.is_ascii_uppercase()
                        && letters.get(at + 1).is_some_and(char::is_ascii_lowercase)
            });
        if joins {
            words.push('_');
        }
        words.push(letter.to_ascii_lowercase());
    }
    let vowel = |c: char| "aeiou".contains(c);
    let mut end = words.chars().rev();
    let (last, before) = (end.next(), end.next());
    if last == Some('y') && before.is_some_and(|c| !vowel(c)) {
        words.pop();
        words + "ies"
    } else if ["s", "x", "z", "ch", "sh"].iter().any(|one| words.ends_with(one)) {
        words + "es"
    } else {
        words + "s"
    }
}
