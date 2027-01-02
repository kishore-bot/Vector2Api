//! Python code as statements of words and signs, for the check of a change.
//! Comments are left out, a bracket or `\` joins lines, and the code inside an
//! f-string is read as code. What cannot be read clearly is an error.

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Kind {
    Name,
    Text,
    Sign,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Token {
    pub kind: Kind,
    pub text: String,
    /// The brackets around it.
    pub depth: usize,
}

impl Token {
    pub fn is(&self, text: &str) -> bool {
        self.kind != Kind::Text && self.text == text
    }
}

pub(crate) type Statement = Vec<Token>;

/// Words that begin a line whose `:` ends a header: what follows is read on its own.
const HEADERS: [&str; 14] = [
    "if", "elif", "else", "while", "for", "with", "def", "class", "try", "except", "finally", "match", "case", "async",
];
const SIGNS: [&str; 24] = [
    "**=", "//=", ">>=", "<<=", "...", "->", ":=", "==", "!=", "<=", ">=", "+=", "-=", "*=", "/=", "%=", "&=", "|=",
    "^=", "@=", "**", "//", "<<", ">>",
];
const PREFIXES: [&str; 11] = ["r", "u", "b", "br", "rb", "f", "fr", "rf", "t", "tr", "rt"];

type Read<T> = Result<T, ()>;

struct Reader<'a> {
    text: &'a str,
    at: usize,
    brackets: Vec<char>,
    now: Statement,
    done: Vec<Statement>,
    /// The closing quotes of the f-strings around the place that is read.
    around: Vec<String>,
}

pub(crate) fn statements(text: &str) -> Read<Vec<Statement>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut reader = Reader { text, at: 0, brackets: Vec::new(), now: Vec::new(), done: Vec::new(), around: Vec::new() };
    while reader.peek().is_some() {
        reader.step()?;
    }
    if !reader.brackets.is_empty() {
        return Err(());
    }
    reader.end();
    Ok(reader.done)
}

impl Reader<'_> {
    fn rest(&self) -> &str {
        &self.text[self.at..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn next(&mut self) -> Option<char> {
        let found = self.peek()?;
        self.at += found.len_utf8();
        Some(found)
    }

    fn push(&mut self, kind: Kind, text: &str) {
        self.now.push(Token { kind, text: text.to_owned(), depth: self.brackets.len() });
    }

    fn end(&mut self) {
        if !self.now.is_empty() {
            self.done.push(std::mem::take(&mut self.now));
        }
    }

    /// One token, comment, space or end of a line.
    fn step(&mut self) -> Read<()> {
        let Some(c) = self.peek() else { return Ok(()) };
        match c {
            '#' if !self.around.is_empty() => return Err(()),
            '#' => self.at += self.rest().find(['\n', '\r']).unwrap_or(self.rest().len()),
            '\n' | '\r' | ';' => {
                self.next();
                if self.brackets.is_empty() {
                    self.end();
                }
            }
            '\\' => {
                self.next();
                if self.next() == Some('\r') && self.peek() == Some('\n') {
                    self.next();
                } else if !matches!(self.text[..self.at].chars().last(), Some('\n' | '\r')) {
                    return Err(());
                }
            }
            '\'' | '"' => self.string(false)?,
            c if c.is_alphanumeric() || c == '_' => self.word()?,
            c if c.is_whitespace() => {
                self.next();
            }
            _ => self.sign()?,
        }
        Ok(())
    }

    fn word(&mut self) -> Read<()> {
        let rest = self.rest();
        let long = rest.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(rest.len());
        let word = rest[..long].to_owned();
        self.at += long;
        let prefix = word.to_ascii_lowercase();
        if matches!(self.peek(), Some('\'' | '"')) && PREFIXES.contains(&prefix.as_str()) {
            return self.string(prefix.contains(['f', 't']));
        }
        self.push(Kind::Name, &word);
        Ok(())
    }

    fn sign(&mut self) -> Read<()> {
        let found = SIGNS.iter().find(|sign| self.rest().starts_with(**sign));
        let sign = match found {
            Some(sign) => (*sign).to_owned(),
            None => self.peek().map(String::from).ok_or(())?,
        };
        self.at += sign.len();
        match sign.as_str() {
            "(" | "[" | "{" => {
                self.push(Kind::Sign, &sign);
                self.brackets.extend(sign.chars());
                return Ok(());
            }
            ")" | "]" | "}" => {
                let open = match sign.as_str() {
                    ")" => '(',
                    "]" => '[',
                    _ => '{',
                };
                if self.brackets.pop() != Some(open) {
                    return Err(());
                }
            }
            _ => {}
        }
        self.push(Kind::Sign, &sign);
        // `match` and `case` are also plain names: `match: str` is no header.
        let long = self.now.len() > 2;
        let header = self.now.first().is_some_and(|first| {
            HEADERS.iter().any(|word| first.is(word)) && (long || !(first.is("match") || first.is("case")))
        });
        if sign == ":" && header && self.brackets.is_empty() {
            self.end();
        }
        Ok(())
    }

    /// From the opening quote on. `format`: an f-string, whose fields are code.
    fn string(&mut self, format: bool) -> Read<()> {
        let quote = self.next().ok_or(())?;
        let three: String = [quote; 2].iter().collect();
        let triple = self.rest().starts_with(&three);
        if triple {
            self.at += 2;
        }
        let close: String = vec![quote; if triple { 3 } else { 1 }].iter().collect();
        // A quote that could end a string around this one is not read.
        if self.around.iter().any(|outer| close.starts_with(outer.as_str())) {
            return Err(());
        }
        let place = self.now.len();
        self.push(Kind::Text, "");
        let mut held = String::new();
        while !self.rest().starts_with(&close) {
            let c = self.next().ok_or(())?;
            held.push(c);
            let ends_outer = self.around.iter().any(|outer| held.ends_with(outer.as_str()));
            if ends_outer || (!triple && matches!(c, '\n' | '\r')) {
                return Err(());
            }
            match c {
                // `\{` in an f-string: the brace still opens a field.
                '\\' if !(format && matches!(self.peek(), Some('{' | '}'))) => held.push(self.next().ok_or(())?),
                '{' | '}' if format && self.peek() == Some(c) => held.push(self.next().ok_or(())?),
                '{' if format => held.push_str(&self.field(&close, triple)?),
                '}' if format => return Err(()),
                _ => {}
            }
        }
        self.at += close.len();
        self.now.get_mut(place).ok_or(())?.text = held;
        Ok(())
    }

    /// A field of an f-string, after its `{`. Its code goes in as `(...)`.
    fn field(&mut self, close: &str, triple: bool) -> Read<String> {
        let from = self.at;
        let depth = self.brackets.len();
        self.push(Kind::Sign, "(");
        self.brackets.push('(');
        self.around.push(close.to_owned());
        loop {
            let c = self.peek().ok_or(())?;
            if !triple && matches!(c, '\n' | '\r') {
                return Err(());
            }
            let outside = self.brackets.len() == depth + 1;
            if outside && c == '}' {
                self.next();
                break;
            }
            if outside && c == ':' {
                self.next();
                self.spec(close, triple)?;
                break;
            }
            self.step()?;
        }
        self.around.pop();
        self.brackets.truncate(depth);
        self.push(Kind::Sign, ")");
        Ok(self.text[from..self.at].to_owned())
    }

    /// The format after `:` in a field, to the `}` of the field.
    fn spec(&mut self, close: &str, triple: bool) -> Read<()> {
        loop {
            match self.next().ok_or(())? {
                '}' => return Ok(()),
                '{' => drop(self.field(close, triple)?),
                '\'' | '"' | '\\' => return Err(()),
                '\n' | '\r' if !triple => return Err(()),
                _ => {}
            }
        }
    }
}
