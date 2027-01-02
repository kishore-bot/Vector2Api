//! What stands behind a secret name, in code and in any other text: one reading from
//! the start to the end that knows strings and comments.

use std::collections::BTreeMap;

use crate::hide::{INNER, NO_VALUE, VALUE, at_of, closed, holds_secrets, is_name, literal, replace, secret_name};

/// How far a type or the end of a call is looked for.
const NEAR: usize = 300;

/// Where the reading is: in code, in a string or in a comment.
#[derive(Clone, Copy, PartialEq)]
enum State {
    Plain,
    Text(u8),
    /// A text of three quotes over several lines, in Python only.
    Long(u8),
    Comment,
}

struct Names<'a> {
    text: &'a str,
    code: bool,
    /// What is hidden: start to end and what stands there instead.
    hidden: BTreeMap<usize, (usize, &'static str)>,
    /// Up to here every string of a secret value has been looked at.
    scanned: usize,
    state: State,
    read: usize,
    line: usize,
    /// The last end of a line that was found, and from where.
    end: (usize, usize),
    /// The line whose following line was looked at.
    followed: usize,
}

pub(crate) fn named(text: &str, code: bool) -> String {
    let mut names = Names {
        text,
        code,
        hidden: BTreeMap::new(),
        scanned: 0,
        state: State::Plain,
        read: 0,
        line: 0,
        end: (1, 0),
        followed: usize::MAX,
    };
    let mut at = 0;
    while at < text.len() {
        if !is_name(names.at(at)) {
            at += 1;
            continue;
        }
        let start = at;
        while is_name(names.at(at)) {
            at += 1;
        }
        let covered = names.hidden.range(..=start).next_back().is_some_and(|(_, span)| span.0 > start);
        if !covered && secret_name(&text[start..at]) {
            names.read_to(start);
            names.value_of(start, at);
        }
    }
    let (mut out, mut from) = (String::with_capacity(text.len()), 0);
    for (start, (end, with)) in names.hidden {
        if start >= from {
            out.push_str(&text[from..start]);
            replace(&mut out, with, &text[start..end]);
        }
        from = from.max(end);
    }
    out.push_str(&text[from..]);
    out
}

impl Names<'_> {
    /// The byte at `at`; 0 behind the end.
    fn at(&self, at: usize) -> u8 {
        at_of(self.text, at)
    }

    fn read_to(&mut self, to: usize) {
        while self.read < to {
            let (at, byte) = (self.read, self.at(self.read));
            let three = self.at(at + 1) == byte && self.at(at + 2) == byte;
            self.read += 1;
            if byte == b'\n' {
                self.line = at + 1;
                if !matches!(self.state, State::Long(_)) {
                    self.state = State::Plain;
                }
                continue;
            }
            match self.state {
                State::Plain if byte == b'#' && self.code => self.state = State::Comment,
                State::Plain if byte == b'"' || byte == b'\'' && self.opens(at) => {
                    if three && self.code {
                        self.state = State::Long(byte);
                        self.read += 2;
                    } else {
                        self.state = State::Text(byte);
                    }
                }
                State::Text(_) | State::Long(_) if byte == b'\\' && self.at(at + 1) != b'\n' => self.read += 1,
                State::Text(quote) if byte == quote => self.state = State::Plain,
                State::Long(quote) if byte == quote && three => {
                    self.state = State::Plain;
                    self.read += 2;
                }
                _ => {}
            }
        }
    }

    /// An apostrophe inside a word, as in `it's`, opens no string.
    fn opens(&self, at: usize) -> bool {
        let before = |back: usize| if at >= back { self.at(at - back) } else { 0 };
        !before(1).is_ascii_alphanumeric() || b"rbfuRBFU".contains(&before(1)) && !before(2).is_ascii_alphanumeric()
    }

    fn hide(&mut self, start: usize, end: usize, with: &'static str) {
        if end > start {
            let span = self.hidden.entry(start).or_insert((end, with));
            if end > span.0 {
                *span = (end, with);
            }
        }
    }

    fn spaces(&self, mut at: usize) -> usize {
        loop {
            match self.at(at) {
                b' ' | b'\t' => at += 1,
                b'\\' if matches!(self.at(at + 1), b'\n' | b'\r') => {
                    at += 1;
                    while matches!(self.at(at), b'\n' | b'\r' | b' ' | b'\t') {
                        at += 1;
                    }
                }
                _ => return at,
            }
        }
    }

    fn line_end(&mut self, at: usize) -> usize {
        if !(self.end.0..=self.end.1).contains(&at) {
            self.end = (at, self.text[at..].find('\n').map_or(self.text.len(), |found| at + found));
        }
        self.end.1
    }

    fn trimmed(&self, start: usize, end: usize) -> usize {
        start + self.text[start..end].trim_end().len()
    }

    /// Finds what stands behind the secret name `start..end` and hides it.
    fn value_of(&mut self, start: usize, end: usize) {
        if self.text[start..end].eq_ignore_ascii_case("bearer") {
            self.after_bearer(end);
        }
        // `"password": value` of Python: the string only holds the name.
        let named = matches!(self.state, State::Text(quote) if self.at(end) == quote);
        let code = self.code && (self.state == State::Plain || named);
        let mut at = end;
        let mut quotes = 0;
        while matches!(self.at(at), b' ' | b'\t' | b'\\' | b'"' | b'\'' | b']' | b')') {
            quotes += u8::from(matches!(self.at(at), b'"' | b'\''));
            at += 1;
        }
        if self.at(at) == b'!' && self.at(at + 1) == b'=' {
            at += 1;
        }
        let sep = self.at(at);
        if sep == b'(' && quotes == 0 && holds_secrets(&self.text[start..end].to_ascii_lowercase()) {
            return self.expression(at);
        }
        if sep == b',' && quotes > 0 && self.argument(start) {
            return self.expression(at + 1);
        }
        if sep != b':' && sep != b'=' {
            return;
        }
        at += 1;
        while matches!(self.at(at), b'=' | b':' | b'>') {
            at += 1;
        }
        // `"password: x"`: name and value in one string, which ends the value.
        match (self.state, quotes) {
            (State::Text(quote), 0) => return self.rest_of_string(at, quote, false),
            (State::Long(quote), 0) => return self.in_long(at, quote),
            _ => {}
        }
        if sep == b':'
            && let Some(behind) = self.after_type(at, code)
        {
            at = behind;
        }
        at = self.spaces(at);
        let comment = self.at(at) == b'#' && self.at(at.wrapping_sub(1)) == b' ';
        if matches!(self.at(at), 0 | b'\n' | b'\r') || comment {
            // A name without quotes and `:` at the end of a line of Python opens a block.
            if !(code && sep == b':' && quotes == 0) {
                self.next_line(at, code);
            }
            return;
        }
        if !code && sep == b':' && matches!(self.at(at), b'|' | b'>') && self.block(at) {
            return;
        }
        self.value(at, code);
    }

    /// `Bearer abc123` without `:` or `=`.
    fn after_bearer(&mut self, end: usize) {
        let start = self.spaces(end);
        if start == end {
            return;
        }
        let mut at = start;
        while is_name(self.at(at)) || matches!(self.at(at), b'.' | b'+' | b'/' | b'=') {
            at += 1;
        }
        let word = &self.text[start..at];
        if word.len() >= 6 && word.bytes().any(|byte| byte.is_ascii_digit()) {
            self.hide(start, at, INNER);
        }
    }

    /// Whether the quoted name at `start` is the first argument of a call.
    fn argument(&self, start: usize) -> bool {
        start >= 3 && self.at(start - 2) == b'(' && is_name(self.at(start - 3))
    }

    /// In a text of three quotes: a string there is a value of its own.
    fn in_long(&mut self, from: usize, quote: u8) {
        let at = self.spaces(from);
        if self.three(at, quote) {
            return;
        }
        match literal(self.text, at) {
            Some((open, end)) => self.hide_literal(at, open, end),
            None => self.rest_of_string(at, quote, true),
        }
    }

    fn three(&self, at: usize, quote: u8) -> bool {
        (at..at + 3).all(|next| self.at(next) == quote)
    }

    fn rest_of_string(&mut self, from: usize, quote: u8, long: bool) {
        let from = self.spaces(from);
        let mut at = from;
        while !matches!(self.at(at), 0 | b'\n') && !(self.at(at) == quote && (!long || self.three(at, quote))) {
            at += if self.at(at) == b'\\' && self.at(at + 1) != b'\n' { 2 } else { 1 };
        }
        let end = self.trimmed(from, at.min(self.text.len()));
        self.hide(from, end, INNER);
    }

    /// Behind the `=` of `name: Type = value`.
    fn after_type(&self, from: usize, code: bool) -> Option<usize> {
        let start = self.spaces(from);
        let mut at = start;
        let mut depth = 0usize;
        while at - start < NEAR {
            match self.at(at) {
                b'[' => depth += 1,
                b']' if depth > 0 => depth -= 1,
                byte if byte.is_ascii_alphanumeric() || b"_.".contains(&byte) => {}
                b' ' | b'|' | b',' if depth > 0 => {}
                b'|' => at = self.spaces(at + 1) - 1,
                b' ' if matches!(self.at(self.spaces(at)), b'=' | b'|') => at = self.spaces(at) - 1,
                _ => break,
            }
            at += 1;
        }
        let kind = &self.text[start..at.min(self.text.len())];
        let first = kind.split(['[', ' ', '|', '=']).next().unwrap_or_default();
        let known = NO_VALUE.contains(&first) || kind.contains('[');
        let spaced = at > start && self.at(at - 1) == b' ';
        let assigns = self.at(at) == b'=' && self.at(at + 1) != b'=';
        (assigns && at > start && (known || code && spaced)).then_some(at + 1)
    }

    /// The value is not on the line of its name.
    fn next_line(&mut self, from: usize, code: bool) {
        let mut at = self.line_end(from);
        // Once for a line: every name on it would find the same.
        if at == self.followed {
            return;
        }
        self.followed = at;
        while matches!(self.at(at), b'\n' | b'\r' | b' ' | b'\t') {
            at += 1;
        }
        let line = self.text[..at].rfind('\n').map_or(0, |found| found + 1);
        if !code && self.text[at..].starts_with("- ") && at - line >= self.indent() {
            return self.list(at, at - line);
        }
        if literal(self.text, at).is_some() || matches!(self.at(at), b'(' | b'[' | b'{') {
            return self.value(at, code);
        }
        let end = self.line_end(at);
        let end = self.trimmed(at, end);
        if !code && at - line > self.indent() && !self.text[at..end].contains([':', '=']) {
            self.hide(at, end, VALUE);
        }
    }

    /// `- a` lines of YAML: the whole list, from behind the first dash.
    fn list(&mut self, first: usize, indent: usize) {
        let mut at = self.line_end(first);
        let mut last = self.trimmed(first, at);
        while at < self.text.len() {
            let line = at + 1;
            at = self.line_end(line);
            let content = self.text[line..at].trim_start();
            if content.trim_end().is_empty() {
                continue;
            }
            let further = self.text[line..at].len() - content.len();
            if further < indent || further == indent && !content.starts_with("- ") {
                break;
            }
            last = self.trimmed(line, at);
        }
        self.hide(self.spaces(first + 1), last, VALUE);
    }

    fn indent(&self) -> usize {
        let line = &self.text.as_bytes()[self.line..];
        line.iter().take_while(|byte| matches!(byte, b' ' | b'\t')).count()
    }

    /// `key: |` of YAML: every line that is further in.
    fn block(&mut self, from: usize) -> bool {
        let mut at = from + 1;
        while matches!(self.at(at), b'-' | b'+' | b' ' | b'\r') || self.at(at).is_ascii_digit() {
            at += 1;
        }
        if self.at(at) != b'\n' {
            return false;
        }
        let indent = self.indent();
        let (mut first, mut last) = (None, 0);
        while at < self.text.len() {
            let line = at + 1;
            at = self.line_end(line);
            let content = self.text[line..at].trim_start();
            if content.trim_end().is_empty() {
                continue;
            }
            if self.text[line..at].len() - content.len() <= indent {
                break;
            }
            first.get_or_insert(at - content.len());
            last = self.trimmed(line, at);
        }
        if let Some(first) = first {
            self.hide(first, last, VALUE);
        }
        true
    }

    fn value(&mut self, at: usize, code: bool) {
        if let Some((open, end)) = literal(self.text, at) {
            return self.literals(at, open, end, code);
        }
        if code {
            return self.expression(at);
        }
        if matches!(self.at(at), b'(' | b'[' | b'{') {
            self.expression(at);
            let mut first = at + 1;
            while matches!(self.at(first), b' ' | b'\t' | b'\r' | b'\n') {
                first += 1;
            }
            // `[a, b]` of YAML: what stands there without quotes goes too.
            if literal(self.text, first).is_none() && !matches!(self.at(first), 0 | b'(' | b'[' | b'{' | b')' | b']' | b'}') {
                let end = self.line_end(at).max(self.scanned);
                let end = self.trimmed(at, end);
                self.hide(at, end, VALUE);
            }
            return;
        }
        let mut word = at;
        while is_name(self.at(word)) || self.at(word) == b'.' {
            word += 1;
        }
        let kept = &self.text[at..word];
        let number = !kept.is_empty() && kept.bytes().all(|byte| byte.is_ascii_digit() || b"._".contains(&byte));
        // Nothing may follow: `Authorization: Token abc` has the word of a type in front.
        if (number || NO_VALUE.contains(&kept)) && self.ends(word) {
            return;
        }
        if word > at && closed(self.text, word, NEAR).is_some_and(|behind| self.ends(behind)) {
            return self.expression(at);
        }
        let end = self.line_end(at);
        let end = self.trimmed(at, end);
        self.hide(at, end, VALUE);
    }

    fn ends(&self, at: usize) -> bool {
        matches!(self.at(self.spaces(at)), 0 | b'\n' | b'\r' | b',' | b')' | b']' | b'}' | b';' | b'#' | b'|' | b'"' | b'\'' | b'`')
    }

    fn hide_literal(&mut self, at: usize, open: usize, end: usize) {
        if self.text[at..open].contains('\\') {
            // A string inside a string, as in JSON: the quotes stay.
            let close = if self.text[open..end].ends_with(['"', '\'']) { 2 } else { 0 };
            self.hide(open, end - close, INNER);
        } else {
            self.hide(at, end, VALUE);
        }
    }

    /// A string as value, and what is joined to it.
    fn literals(&mut self, at: usize, open: usize, end: usize, code: bool) {
        self.hide_literal(at, open, end);
        let mut next = self.spaces(end);
        while self.at(next) == b'+' || literal(self.text, next).is_some() {
            match literal(self.text, next) {
                Some((open, end)) => {
                    self.hide_literal(next, open, end);
                    next = self.spaces(end);
                }
                None => next = self.spaces(next + 1),
            }
        }
        // `"" or "x"`.
        if code {
            self.expression(next);
        }
    }

    /// Hides every string up to the end of the expression, except names that are looked up.
    fn expression(&mut self, from: usize) {
        if from < self.scanned {
            return;
        }
        let mut at = self.spaces(from);
        let mut depth = 0usize;
        while at < self.text.len() {
            let byte = self.at(at);
            let word = at > 0 && is_name(self.at(at - 1));
            // Not inside a word: an apostrophe there opens no string.
            if let Some((open, end)) = if word { None } else { literal(self.text, at) } {
                let key = depth > 0 && self.at(self.spaces(end)) == b':';
                if !key && !self.looked_up(at) {
                    self.hide_literal(at, open, end);
                }
                at = end;
                continue;
            }
            match byte {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' | b',' | b';' | b'\n' if depth == 0 => break,
                b')' | b']' | b'}' => depth -= 1,
                b'#' if self.code && !word => {
                    at = self.line_end(at);
                    continue;
                }
                _ => {}
            }
            at += 1;
        }
        self.scanned = at;
    }

    /// `env["X"]`, `getenv("X"` and `.get("X"`: the string names what is looked up.
    fn looked_up(&self, at: usize) -> bool {
        let mut from = at.saturating_sub(40);
        while !self.text.is_char_boundary(from) {
            from += 1;
        }
        let before = self.text[from..at].trim_end();
        if let Some(of) = before.strip_suffix('[') {
            return of.ends_with(|c: char| c.is_ascii_alphanumeric() || "_])".contains(c));
        }
        before.strip_suffix('(').is_some_and(|call| {
            let name = call.rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).next();
            matches!(name, Some("get" | "getenv" | "env" | "config"))
        })
    }
}
