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
    Uuid,
    Decimal,
}

impl Base {
    pub const ALL: [Self; 9] = [
        Self::Int,
        Self::Float,
        Self::Str,
        Self::Bool,
        Self::Bytes,
        Self::Date,
        Self::Datetime,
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
    pub optional: bool,
    /// The default `title`, which may not be empty.
    pub filled: bool,
}

impl Field {
    pub fn title() -> Self {
        Self { name: "title".into(), base: Base::Str, list: false, optional: false, filled: true }
    }

    /// The type as a model and an answer write it.
    pub fn hint(&self) -> String {
        // The engine refuses bytes without a size limit.
        let base = match self.base {
            Base::Bytes => "Annotated[bytes, MaxLen(65536)]".to_owned(),
            base => base.word().to_owned(),
        };
        let one = if self.list { format!("list[{base}]") } else { base };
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
        if self.list { format!("[{value}]") } else { value.to_owned() }
    }
}

/// Fields that may be left out come last: a dataclass needs it.
pub(super) fn ordered(fields: &[Field]) -> Vec<&Field> {
    let (given, left): (Vec<_>, Vec<_>) = fields.iter().partition(|one| !one.optional);
    given.into_iter().chain(left).collect()
}
