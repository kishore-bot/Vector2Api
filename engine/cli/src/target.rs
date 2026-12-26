//! What the developer names: `app.py`, `folder/file.py` or `package.module`,
//! each with an optional `:name` of the App.

use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// The text as typed. A child process gets this, so it can split it again.
    pub text: String,
    /// The file or the module, without the name.
    pub source: String,
    /// The name of the App, after `:`.
    pub name: Option<String>,
}

impl Target {
    /// Splits at the first `:` after a Windows drive such as `C:\`, which is
    /// part of the path and not the name.
    pub fn parse(text: &str) -> Self {
        let bytes = text.as_bytes();
        let drive = bytes.len() >= 3 && bytes[1] == b':' && matches!(bytes[2], b'\\' | b'/');
        let start = if drive { 2 } else { 0 };
        let (source, name) = match text[start..].find(':') {
            Some(at) => (
                &text[..start + at],
                Some(text[start + at + 1..].to_string()),
            ),
            None => (text, None),
        };
        Self {
            text: text.to_string(),
            source: source.to_string(),
            name,
        }
    }

    /// A `.py` file is loaded from its path. Anything else is a module name.
    pub fn is_file(&self) -> bool {
        self.source.ends_with(".py")
    }

    /// Where the project is: the folder of the file, or the current folder.
    pub fn folder(&self) -> PathBuf {
        let base = std::env::current_dir().unwrap_or_default();
        match self
            .is_file()
            .then(|| std::path::Path::new(&self.source).parent())
            .flatten()
        {
            Some(parent) if !parent.as_os_str().is_empty() => base.join(parent),
            _ => base,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Target;

    #[test]
    fn plain_file_and_module() {
        let file = Target::parse("app.py");
        assert_eq!((file.source.as_str(), file.name.clone()), ("app.py", None));
        assert!(file.is_file());
        let module = Target::parse("shop.api");
        assert_eq!(module.source, "shop.api");
        assert!(!module.is_file());
    }

    #[test]
    fn name_after_colon() {
        let target = Target::parse("app.py:api");
        assert_eq!(target.source, "app.py");
        assert_eq!(target.name.as_deref(), Some("api"));
        assert_eq!(target.text, "app.py:api");
    }

    #[test]
    fn drive_letter_is_not_a_name() {
        let target = Target::parse("C:\\work\\app.py");
        assert_eq!(target.source, "C:\\work\\app.py");
        assert_eq!(target.name, None);
        let named = Target::parse("C:/work/app.py:web");
        assert_eq!(named.source, "C:/work/app.py");
        assert_eq!(named.name.as_deref(), Some("web"));
    }
}
