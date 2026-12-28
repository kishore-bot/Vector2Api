//! Reads `CookieSession[T]`: the class that the browser keeps, its check, how it
//! is written and the name of its cookie. A class is read once, so every route
//! with it shares one description.

use std::fmt;
use std::sync::{Arc, OnceLock};

use pyo3::prelude::*;
use v2_config::SessionCookieSettings;
use v2_schema::Type;

use super::build::Builder;
use super::tools::{Tools, type_name};
use crate::bridge::cookie_session::CookieSession;
use crate::bridge::promise::Promise;
use crate::errors::stop;

/// Before the name of the class. A browser takes such a cookie only over HTTPS,
/// from this host and no other.
const PREFIX: &str = "__Host-s-";

/// What `[session]` and `[limits]` say, set once all routes are read.
pub(crate) struct CookieKeys {
    pub settings: SessionCookieSettings,
    /// The longest `Set-Cookie` of one class, in bytes.
    pub most: usize,
}

pub(crate) struct CookieShape {
    pub name: String,
    pub class: Py<PyAny>,
    pub ty: Type,
    pub builder: Builder,
    pub promise: Option<Promise>,
    pub keys: OnceLock<Arc<CookieKeys>>,
}

impl fmt::Debug for CookieShape {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name)
    }
}

/// `ShoppingCart` is `shopping-cart`, `HTTPState` is `http-state`.
fn kebab(name: &str) -> String {
    let letters: Vec<char> = name.chars().collect();
    let mut out = String::with_capacity(name.len() + 4);
    for (at, &c) in letters.iter().enumerate() {
        if c == '_' {
            if !out.is_empty() && !out.ends_with('-') {
                out.push('-');
            }
            continue;
        }
        let before = at.checked_sub(1).map(|at| letters[at]);
        let starts = c.is_ascii_uppercase()
            && before.is_some_and(|one| {
                one.is_ascii_lowercase()
                    || one.is_ascii_digit()
                    || one.is_ascii_uppercase() && letters.get(at + 1).is_some_and(char::is_ascii_lowercase)
            });
        if starts && !out.ends_with('-') {
            out.push('-');
        }
        out.push(c.to_ascii_lowercase());
    }
    out.trim_end_matches('-').to_owned()
}

/// Whether the hint is `CookieSession` or `CookieSession[T]`.
pub(crate) fn is_cookie_session<'py>(tools: &Tools<'py>, hint: &Bound<'py, PyAny>) -> PyResult<bool> {
    let class = tools.py.get_type::<CookieSession>().into_any();
    Ok(hint.is(&class) || tools.is_origin(hint, &class)?)
}

impl<'py> Tools<'py> {
    /// The description of the `T` of `CookieSession[T]`. The names in the cookie
    /// are those of Python, whatever `json_names=` says.
    pub(crate) fn cookie_shape(&self, hint: &Bound<'py, PyAny>, here: &str) -> PyResult<Arc<CookieShape>> {
        let args = self.args(hint)?;
        let [said] = args.as_slice() else {
            stop!("{here}: write CookieSession[TheClass], such as CookieSession[Cart]");
        };
        // `type Basket = Cart` and `Annotated[Cart, ...]` are `Cart`.
        let mut hint = said.clone();
        loop {
            if let Some(value) = self.aliased(&hint)? {
                hint = value;
            } else if self.is_origin(&hint, &self.annotated)? {
                hint = self.args(&hint)?.remove(0);
            } else {
                break;
            }
        }
        let shape = self.shape(said, here)?;
        let nullable = shape.nullable;
        let (ty, builder) = shape.checked();
        let class = match &builder {
            Builder::Object(class, ..) if !nullable && self.is_dataclass(class.bind(self.py))? => {
                class.clone_ref(self.py).into_any()
            }
            _ => stop!("{here}: CookieSession takes one dataclass, as a body does"),
        };
        if builder.has_secret() {
            stop!("{here}: a Secret cannot be kept in a cookie. Keep an id and leave the secret on the server.");
        }
        let class = class.bind(self.py);
        let found = self.cookies.borrow().iter().find(|one| one.class.bind(self.py).is(class)).cloned();
        // The same class of other values, such as `Page[int]` and `Page[str]`, is another cookie.
        if let Some(found) = found.filter(|one| format!("{:?}", one.ty) == format!("{ty:?}")) {
            return Ok(found);
        }
        let text = kebab(&type_name(class));
        let token = |b: u8| b.is_ascii_alphanumeric() || b == b'-';
        if text.is_empty() || text.len() > 64 || !text.bytes().all(token) {
            stop!("{here}: the name of the class makes the name of the cookie. Give it ASCII letters, at most 64.");
        }
        let name = format!("{PREFIX}{text}");
        if self.cookies.borrow().iter().any(|one| one.name == name) {
            stop!("{here}: two classes of CookieSession are both named {name}. Give one of them another name.");
        }
        let made = Arc::new(CookieShape {
            name,
            class: class.clone().unbind(),
            ty,
            builder,
            promise: Promise::of(self, &hint, here)?,
            keys: OnceLock::new(),
        });
        self.cookies.borrow_mut().push(made.clone());
        Ok(made)
    }
}

#[cfg(test)]
mod tests {
    use super::kebab;

    #[test]
    fn a_class_name_is_written_with_dashes() {
        for (class, wanted) in [
            ("Cart", "cart"), ("ShoppingCart", "shopping-cart"), ("HTTPState", "http-state"),
            ("Look2Feel", "look2-feel"), ("_My__Cart_", "my-cart"), ("A", "a"),
        ] {
            assert_eq!(kebab(class), wanted, "{class}");
        }
    }
}
