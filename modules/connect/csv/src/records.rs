//! Reads the records of a CSV text the way Python's `csv.reader` does with
//! `strict=True`: a quoted cell may hold line breaks, a doubled quote is one quote,
//! and a broken quote is an error. A blank line gives no record.

/// One record, with the line where it starts.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Record {
    pub(crate) line: usize,
    pub(crate) cells: Vec<String>,
}

/// A record that cannot be read. The rest of the file is not read.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Broken {
    pub(crate) line: usize,
    pub(crate) message: String,
}

pub(crate) struct Records<'a> {
    rest: &'a str,
    /// Lines that are finished before `rest`.
    lines: usize,
    delimiter: char,
}

impl<'a> Records<'a> {
    pub(crate) fn new(text: &'a str, delimiter: char) -> Self {
        Self { rest: text, lines: 0, delimiter }
    }

    /// The next record. `None` at the end of the text.
    pub(crate) fn next_record(&mut self) -> Option<Result<Record, Broken>> {
        loop {
            if self.rest.is_empty() {
                return None;
            }
            let line = self.lines + 1;
            if let Some(after) = strip_line_end(self.rest) {
                self.rest = after;
                self.lines += 1;
                continue;
            }
            return Some(self.record(line));
        }
    }

    fn record(&mut self, line: usize) -> Result<Record, Broken> {
        let mut cells = Vec::new();
        loop {
            let (cell, ends) = self.cell(line)?;
            cells.push(cell);
            if ends {
                return Ok(Record { line, cells });
            }
        }
    }

    /// One cell. Gives the cell, and whether it ends the record.
    fn cell(&mut self, line: usize) -> Result<(String, bool), Broken> {
        if self.rest.starts_with('"') {
            return self.quoted(line);
        }
        let end = self.rest.find([self.delimiter, '\n', '\r']);
        let end = end.unwrap_or(self.rest.len());
        let cell = self.rest[..end].to_owned();
        let tail = &self.rest[end..];
        if tail.starts_with('\r') && !tail.starts_with("\r\n") {
            return Err(broken(line, "new-line character seen in unquoted field"));
        }
        if let Some(after) = tail.strip_prefix(self.delimiter) {
            self.rest = after;
            return Ok((cell, false));
        }
        self.rest = strip_line_end(tail).unwrap_or(tail);
        if tail.is_empty() {
            return Ok((cell, true));
        }
        self.lines += 1;
        Ok((cell, true))
    }

    fn quoted(&mut self, line: usize) -> Result<(String, bool), Broken> {
        let mut value = String::new();
        let mut body = &self.rest[1..];
        loop {
            let Some(at) = body.find('"') else {
                return Err(broken(line, "unexpected end of data"));
            };
            value.push_str(&body[..at]);
            let after = &body[at + 1..];
            if let Some(more) = after.strip_prefix('"') {
                value.push('"');
                body = more;
                continue;
            }
            let consumed = self.rest.len() - after.len();
            self.lines += self.rest[..consumed].matches('\n').count();
            self.rest = after;
            return self.after_quote(line, value);
        }
    }

    /// After the closing quote: a delimiter, a line end, or the end of the text.
    fn after_quote(&mut self, line: usize, value: String) -> Result<(String, bool), Broken> {
        if let Some(after) = self.rest.strip_prefix(self.delimiter) {
            self.rest = after;
            return Ok((value, false));
        }
        if self.rest.is_empty() {
            return Ok((value, true));
        }
        if let Some(after) = strip_line_end(self.rest) {
            self.rest = after;
            self.lines += 1;
            return Ok((value, true));
        }
        Err(broken(line, &format!("'{}' expected after '\"'", self.delimiter)))
    }
}

/// Drops one line end (`\n`, `\r\n` or `\r`) from the front, if there is one.
fn strip_line_end(text: &str) -> Option<&str> {
    text.strip_prefix("\r\n").or_else(|| text.strip_prefix('\n')).or_else(|| text.strip_prefix('\r'))
}

fn broken(line: usize, message: &str) -> Broken {
    Broken { line, message: message.to_owned() }
}
