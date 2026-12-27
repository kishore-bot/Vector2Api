//! Validated message templates. Inserted values are appended as text.

use toml::Value;

pub(super) const MAX_FIELDS: usize = 16;
const MAX_TEXT: usize = 4096;
const MAX_OUTPUT: usize = 16 * 1024;
const MAX_SUBSTITUTIONS: usize = 64;

pub(super) fn field_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 64 && name.bytes().enumerate().all(|(index, byte)| {
        byte == b'_' || byte.is_ascii_lowercase() || index > 0 && byte.is_ascii_digit()
    })
}

pub(super) enum Message {
    Plain(Template),
    Plural { one: Template, other: Template },
}

impl Message {
    pub(super) fn is_plural(&self) -> bool {
        matches!(self, Self::Plural { .. })
    }

    pub(super) fn compile(value: Value, fields: &[&str]) -> Result<Self, &'static str> {
        match value {
            Value::String(text) => Template::compile(&text, fields).map(Self::Plain),
            Value::Table(mut table) if fields.contains(&"count") && table.len() == 2 => {
                let (Some(Value::String(one)), Some(Value::String(other))) = (table.remove("one"), table.remove("other")) else {
                    return Err("write both one and other as text");
                };
                let one = Template::compile(&one, fields)?;
                let other = Template::compile(&other, fields)?;
                Ok(Self::Plural { one, other })
            }
            _ => Err("write text, or declare count and write a plural table with one and other"),
        }
    }

    pub(super) fn render(&self, values: &[(String, String)]) -> Result<String, String> {
        if values.len() > MAX_FIELDS {
            return Err("give at most 16 message values".into());
        }
        for (index, (name, value)) in values.iter().enumerate() {
            if !field_name(name) || value.len() > MAX_TEXT || value.contains('\0')
                || values[..index].iter().any(|(earlier, _)| earlier == name)
            {
                return Err("give unique plain field names and text of at most 4096 bytes without NUL".into());
            }
        }
        let template = match self {
            Self::Plain(template) => template,
            Self::Plural { one, other } => {
                let count = value_of("count", values)?.parse::<i64>().map_err(|_| "give an integer count for a plural message")?;
                if count == 1 { one } else { other }
            }
        };
        template.render(values)
    }
}

pub(super) struct Template(Vec<Part>);

enum Part {
    Text(Box<str>),
    Field(Box<str>),
}

impl Template {
    fn compile(text: &str, fields: &[&str]) -> Result<Self, &'static str> {
        if text.len() > MAX_TEXT || text.contains('\0') {
            return Err("use text of at most 4096 bytes without NUL");
        }
        let mut left = text;
        let mut parts = Vec::new();
        let mut seen = 0u32;
        let mut count = 0;
        let brace_error = "use plain {name} placeholders";
        while let Some((literal, tail)) = left.split_once('{') {
            let (name, rest) = tail.split_once('}').ok_or(brace_error)?;
            if literal.contains('}') || !field_name(name) {
                return Err(brace_error);
            }
            let index = fields.iter().position(|&field| field == name).ok_or("remove the undeclared placeholder")?;
            seen |= 1 << index;
            count += 1;
            if count > MAX_SUBSTITUTIONS {
                return Err("use at most 64 placeholders in a message");
            }
            if !literal.is_empty() {
                parts.push(Part::Text(literal.into()));
            }
            parts.push(Part::Field(name.into()));
            left = rest;
        }
        if left.contains('}') {
            return Err(brace_error);
        }
        if seen.count_ones() as usize != fields.len() {
            return Err("include every declared placeholder");
        }
        if !left.is_empty() {
            parts.push(Part::Text(left.into()));
        }
        Ok(Self(parts))
    }

    fn render(&self, values: &[(String, String)]) -> Result<String, String> {
        let mut text = String::new();
        for part in &self.0 {
            let piece = match part {
                Part::Text(text) => text.as_ref(),
                Part::Field(name) => value_of(name, values)?,
            };
            if text.len() + piece.len() > MAX_OUTPUT {
                return Err("use message values that render to at most 16 KiB".into());
            }
            text.push_str(piece);
        }
        Ok(text)
    }
}

fn value_of<'a>(key: &str, values: &'a [(String, String)]) -> Result<&'a str, &'static str> {
    values.iter().find(|(name, _)| name == key).map(|(_, value)| value.as_str()).ok_or("give every required message value")
}
