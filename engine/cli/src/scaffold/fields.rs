//! The fields of a made feature: how each type is written in Python, and two
//! values of it for the test.

/// A type that a model column can have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Base {
    Int,
    Float,
    Str,
    Bool,
    Bytes,
    Date,
    Datetime,
    Time,
    Timedelta,
    Uuid,
    Decimal,
}

impl Base {
    pub const ALL: [Self; 11] = [
        Self::Int,
        Self::Float,
        Self::Str,
        Self::Bool,
        Self::Bytes,
        Self::Date,
        Self::Datetime,
        Self::Time,
        Self::Timedelta,
        Self::Uuid,
        Self::Decimal,
    ];

    pub fn word(self) -> &'static str {
        match self {
            Self::Int => "int",
            Self::Float => "float",
            Self::Str => "str",
            Self::Bool => "bool",
            Self::Bytes => "bytes",
            Self::Date => "date",
            Self::Datetime => "datetime",
            Self::Time => "time",
            Self::Timedelta => "timedelta",
            Self::Uuid => "UUID",
            Self::Decimal => "Decimal",
        }
    }

    /// The first value is stored, the second one replaces it in the test.
    fn samples(self) -> [&'static str; 2] {
        match self {
            Self::Int => ["2", "3"],
            Self::Float => ["1.5", "2.5"],
            Self::Str => ["\"tea\"", "\"coffee\""],
            Self::Bool => ["True", "False"],
            Self::Bytes => ["b\"abc\"", "b\"xyz\""],
            Self::Date => ["date(2030, 1, 2)", "date(2030, 1, 3)"],
            Self::Datetime => [
                "datetime(2030, 1, 2, 3, 4, tzinfo=UTC)",
                "datetime(2030, 1, 3, 3, 4, tzinfo=UTC)",
            ],
            Self::Time => ["time(9, 30)", "time(17, 45)"],
            Self::Timedelta => ["timedelta(minutes=30)", "timedelta(days=1)"],
            Self::Uuid => [
                "UUID(\"6f1c1f34-7a61-4c11-9a4e-2d5f9b0a8c11\")",
                "UUID(\"6f1c1f34-7a61-4c11-9a4e-2d5f9b0a8c12\")",
            ],
            Self::Decimal => ["Decimal(\"9.50\")", "Decimal(\"12.25\")"],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Field {
    pub name: String,
    pub base: Base,
    pub list: bool,
    /// `set[TYPE]`
    pub set: bool,
    pub optional: bool,
    /// The default `title`, which may not be empty.
    pub filled: bool,
}

impl Field {
    pub fn title() -> Self {
        Self { name: "title".into(), base: Base::Str, list: false, set: false, optional: false, filled: true }
    }

    /// The type as a model and an answer write it.
    pub fn hint(&self) -> String {
        // The engine refuses bytes without a size limit.
        let base = match self.base {
            Base::Bytes => "Annotated[bytes, MaxLen(65536)]".to_owned(),
            base => base.word().to_owned(),
        };
        let one = match (self.list, self.set) {
            (true, _) => format!("list[{base}]"),
            (_, true) => format!("set[{base}]"),
            _ => base,
        };
        if self.optional { format!("{one} | None") } else { one }
    }

    /// The type of what comes in.
    pub fn input_hint(&self) -> String {
        match self.filled {
            true => "Annotated[str, MinLen(1), MaxLen(200)]".to_owned(),
            false => self.hint(),
        }
    }

    pub fn sample(&self, second: bool) -> String {
        let value = self.base.samples()[usize::from(second)];
        match (self.list, self.set) {
            (true, _) => format!("[{value}]"),
            (_, true) => format!("{{{value}}}"),
            _ => value.to_owned(),
        }
    }
}

/// Fields that may be left out come last: a dataclass needs it.
pub(super) fn ordered(fields: &[Field]) -> Vec<&Field> {
    let (given, left): (Vec<_>, Vec<_>) = fields.iter().partition(|one| !one.optional);
    given.into_iter().chain(left).collect()
}

/// Names that the table has already, that the model file calls, the names of the
/// types, which a field would hide in its class, and what `save` takes itself.
const TAKEN: [&str; 19] = [
    "id", "tenant_id", "created", "key", "now", "int", "float", "str", "bool", "bytes", "date",
    "datetime", "time", "timedelta", "list", "set", "self", "model", "version",
];

/// Python takes these as names, although they are in `keyword.softkwlist`.
const SOFT: [&str; 5] = ["case", "lazy", "match", "type", "_"];

const TYPES: &str = "int, float, str, bool, bytes, date, datetime, time, timedelta, UUID, Decimal, \
                     list[TYPE] or set[TYPE] (not of bytes), and each with |None for a field that may be left out";

/// `price:Decimal`, `tags:list[str]`, `note:str|None`.
///
/// # Errors
/// A name that cannot be a field, a type that a model has not, or a name twice.
pub(super) fn parse(words: &[String], keywords: &[String]) -> Result<Vec<Field>, String> {
    let mut found: Vec<Field> = Vec::with_capacity(words.len());
    for word in words {
        let one = one(word, keywords)?;
        if found.iter().any(|before| before.name == one.name) {
            return Err(format!("the field {} is given twice. Nothing was changed", one.name));
        }
        found.push(one);
    }
    Ok(found)
}

fn one(word: &str, keywords: &[String]) -> Result<Field, String> {
    let Some((name, written)) = word.split_once(':') else {
        return Err(format!("write a field as name:type, such as price:Decimal, not {word:?}"));
    };
    let plain = name.starts_with(|c: char| c.is_ascii_lowercase())
        && name.len() <= 40
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    let keyword = keywords.iter().any(|one| one == name) && !SOFT.contains(&name);
    if !plain || keyword || TAKEN.contains(&name) {
        return Err(format!(
            "{name:?} cannot be a field. Use small letters, digits and _, start with a letter, \
             and no word of Python, type name, id, tenant_id, created, key, now, model or \
             version. Nothing was changed"
        ));
    }
    let wrong = || format!("{written:?} is no type of a field. Use {TYPES}. Nothing was changed");
    let mut rest: String = written.chars().filter(|c| !c.is_whitespace()).collect();
    let optional = rest.strip_suffix("|None").map(str::to_owned);
    let is_optional = optional.is_some();
    rest = optional.unwrap_or(rest);
    let inner = rest.strip_prefix("list[").and_then(|rest| rest.strip_suffix(']'));
    let list = inner.is_some();
    let unique = rest.strip_prefix("set[").and_then(|rest| rest.strip_suffix(']'));
    let set = unique.is_some();
    let word = inner.or(unique).unwrap_or(&rest);
    let base = Base::ALL.into_iter().find(|base| base.word() == word).ok_or_else(wrong)?;
    if (list || set) && base == Base::Bytes {
        return Err(wrong());
    }
    Ok(Field { name: name.to_owned(), base, list, set, optional: is_optional, filled: false })
}
