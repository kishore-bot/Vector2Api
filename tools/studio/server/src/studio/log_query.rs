//! The query box of the tab "Logs". `key:value` terms and words for the message.
//! The same key twice is "or", two keys are "and", `-` in front means "not".

use super::log_data::{Entry, Level};

const KEYS: &str = "level: logger: message: request: route: age: is:";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Key {
    Level,
    Logger,
    Message,
    Request,
    Route,
    Age,
    Is,
}

const ALL: [Key; 7] = [Key::Level, Key::Logger, Key::Message, Key::Request, Key::Route, Key::Age, Key::Is];

#[derive(Debug, Clone)]
enum Want {
    From(Level),
    Contains(String),
    /// Milliseconds.
    Within(u64),
    Error,
    Traceback,
}

#[derive(Debug, Clone)]
struct Term {
    key: Key,
    want: Want,
    not: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Query {
    terms: Vec<Term>,
}

fn age(value: &str) -> Option<u64> {
    let unit = value.chars().last()?;
    let number: u64 = value[..value.len() - unit.len_utf8()].parse().ok()?;
    let seconds = match unit {
        's' => 1,
        'm' => 60,
        'h' => 3600,
        'd' => 86_400,
        _ => return None,
    };
    number.checked_mul(seconds * 1000)
}

impl Query {
    /// The error says what can be written.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut terms = Vec::new();
        for word in text.split_whitespace() {
            let (not, word) = match word.strip_prefix('-') {
                Some(rest) if !rest.is_empty() => (true, rest),
                _ => (false, word),
            };
            let (key, value) = match word.split_once(':') {
                None => (Key::Message, word),
                Some((name, value)) => {
                    let key = match name.to_ascii_lowercase().as_str() {
                        "level" => Key::Level,
                        "logger" => Key::Logger,
                        "message" => Key::Message,
                        "request" => Key::Request,
                        "route" => Key::Route,
                        "age" => Key::Age,
                        "is" => Key::Is,
                        _ => return Err(format!("There is no key {name}:. The keys are {KEYS}")),
                    };
                    (key, value)
                }
            };
            // The value is not typed yet.
            if value.is_empty() {
                continue;
            }
            let value = value.to_lowercase();
            let want = match key {
                Key::Level => Want::From(
                    Level::read(&value).ok_or("level: takes debug, info, warning, error or critical")?,
                ),
                Key::Age => Want::Within(age(&value).ok_or("age: takes a number and s, m, h or d, such as age:5m")?),
                Key::Is => match value.as_str() {
                    "error" => Want::Error,
                    "traceback" => Want::Traceback,
                    _ => return Err("is: takes error or traceback".into()),
                },
                _ => Want::Contains(value),
            };
            terms.push(Term { key, want, not });
        }
        Ok(Self { terms })
    }

    /// The lines of Studio itself, such as "App stopped", are always shown.
    pub fn matches(&self, entry: &Entry, now_ms: u64) -> bool {
        if entry.mark {
            return true;
        }
        ALL.iter().all(|key| {
            let mut wanted = self.terms.iter().filter(|term| term.key == *key && !term.not).peekable();
            let one_of = wanted.peek().is_none() || wanted.any(|term| found(term, entry, now_ms));
            one_of && !self.terms.iter().any(|term| term.key == *key && term.not && found(term, entry, now_ms))
        })
    }
}

fn found(term: &Term, entry: &Entry, now_ms: u64) -> bool {
    let holds = |text: &str, part: &str| text.to_lowercase().contains(part);
    match &term.want {
        Want::From(level) => entry.level >= Some(*level),
        Want::Within(time) => now_ms.saturating_sub(entry.at_ms) <= *time,
        Want::Error => entry.level >= Some(Level::Error),
        Want::Traceback => entry.traceback(),
        Want::Contains(part) => match term.key {
            Key::Logger => holds(&entry.logger, part),
            Key::Request => entry.request_id.as_deref().is_some_and(|id| holds(id, part)),
            Key::Route => entry.route.as_deref().is_some_and(|route| holds(route, part)),
            _ => holds(&entry.message, part) || entry.exception.as_deref().is_some_and(|trace| holds(trace, part)),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::Query;
    use crate::studio::log_data::{Entry, Level};

    fn entry(level: Option<Level>, logger: &str, message: &str) -> Entry {
        Entry {
            level,
            logger: logger.into(),
            message: message.into(),
            at_ms: 1_000_000,
            ..Entry::default()
        }
    }

    #[test]
    fn keys_are_and_the_same_key_is_or_and_a_minus_is_not() {
        let warn = entry(Some(Level::Warning), "shop.prices", "No Price for tea");
        let info = entry(Some(Level::Info), "shop.orders", "order made");
        let plain = entry(None, "", "a printed line");
        let matches = |query: &str, one: &Entry| Query::parse(query).expect(query).matches(one, 1_060_000);
        assert!(matches("", &plain) && !matches("level:debug", &plain));
        assert!(matches("level:info", &warn) && matches("level:warn", &warn) && !matches("level:warning", &info));
        assert!(matches("logger:shop price", &warn) && !matches("logger:shop price", &info));
        assert!(matches("tea made", &info) && matches("tea made", &warn), "two words are or");
        assert!(!matches("-logger:orders", &info) && matches("-logger:orders", &warn));
        assert!(matches("age:1m", &warn) && !matches("age:30s", &warn) && matches("level:", &plain));
        let failed = Entry { exception: Some("Traceback\nKeyError".into()), ..entry(Some(Level::Error), "a", "failed") };
        assert!(matches("is:error is:traceback keyerror", &failed) && !matches("is:traceback", &warn));
        let mark = Entry { mark: true, ..Entry::default() };
        assert!(matches("level:error", &mark));
    }

    #[test]
    fn an_unknown_key_says_which_keys_exist() {
        let error = Query::parse("tag:x").expect_err("unknown");
        assert!(error.contains("level: logger: message: request: route: age: is:"), "{error}");
        for wrong in ["level:loud", "age:5", "age:m", "is:crash"] {
            assert!(Query::parse(wrong).is_err(), "{wrong}");
        }
    }
}
