//! What looks like a secret: a known shape of a key, or a fixed text given to a
//! name such as `password`.

const NAMES: [&str; 12] = [
    "password", "passwd", "secret", "api_key", "apikey", "private_key", "access_key", "token",
    "client_secret", "secret_key", "signing_key", "encryption_key",
];

/// Values that stand for a secret and are none.
const PLACEHOLDERS: [&str; 9] =
    ["<", "${", "{{", "changeme", "example", "...", "***", "xxxx", "dummy"];

/// Prefix, and how many key characters must follow it.
const PREFIXES: [(&str, usize); 16] = [
    ("ghp_", 20), ("gho_", 20), ("ghu_", 20), ("ghs_", 20), ("ghr_", 20), ("github_pat_", 30),
    ("xoxb-", 10), ("xoxa-", 10), ("xoxp-", 10), ("xoxr-", 10), ("xoxs-", 10), ("sk-ant-", 20),
    ("sk_live_", 20), ("sk-proj-", 20), ("AIza", 30), ("glpat-", 20),
];

/// The name itself says that its value is a secret: `db_password`, `API_KEY`.
pub fn secret_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    NAMES.iter().any(|word| {
        name.strip_suffix(word).is_some_and(|head| head.is_empty() || head.ends_with('_'))
    })
}

/// A fixed text that can be a real secret.
pub fn secret_value(value: &str) -> bool {
    let low = value.to_ascii_lowercase();
    value.len() >= 6
        && !value.contains(char::is_whitespace)
        && !PLACEHOLDERS.iter().any(|one| low.contains(one))
        // A name of a setting or a header, not its value.
        && !secret_name(&low.replace(['-', '.'], "_"))
}

fn key_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-'
}

/// Where known shapes of secrets stand in one line: start and end.
pub fn found(line: &str) -> Vec<(usize, usize)> {
    let bytes = line.as_bytes();
    let mut spans = Vec::new();
    let run = |from: usize| bytes[from..].iter().take_while(|byte| key_byte(**byte)).count();
    for (prefix, least) in PREFIXES {
        for (at, _) in line.match_indices(prefix) {
            let length = run(at + prefix.len());
            if length >= least && (at == 0 || !key_byte(bytes[at - 1])) {
                spans.push((at, at + prefix.len() + length));
            }
        }
    }
    for prefix in ["AKIA", "ASIA"] {
        for (at, _) in line.match_indices(prefix) {
            let tail = bytes[at + 4..]
                .iter()
                .take_while(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
                .count();
            if tail == 16 && (at == 0 || !key_byte(bytes[at - 1])) {
                spans.push((at, at + 20));
            }
        }
    }
    if let Some(at) = line.find("-----BEGIN ")
        && line[at..].contains("PRIVATE KEY-----")
    {
        spans.push((at, line.len()));
    }
    spans
}

/// Where a login stands inside an address. It may well be a made-up one.
pub fn logins(line: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    for (at, _) in line.match_indices("://") {
        let rest = &line[at + 3..];
        let end = rest
            .find(|c: char| c.is_whitespace() || matches!(c, '/' | '"' | '\'' | '`'))
            .unwrap_or(rest.len());
        if let Some((login, _)) = rest[..end].rsplit_once('@')
            && let Some((_, password)) = login.split_once(':')
            && !password.is_empty()
            && !password.starts_with(['{', '$', '<', '*'])
            && !["password", "pass", "secret"].contains(&password)
        {
            spans.push((at + 3, at + 3 + login.len()));
        }
    }
    spans
}

const HIDDEN: &str = "<REDACTED>";

/// The text without anything that looks like a secret, for an answer to an
/// agent.
pub fn redact(text: &str) -> String {
    let lines: Vec<String> = text.split('\n').map(redact_line).collect();
    lines.join("\n")
}

fn redact_line(line: &str) -> String {
    let mut spans = found(line);
    spans.extend(logins(line));
    spans.extend(named(line));
    spans.sort_unstable();
    let mut out = String::new();
    let mut from = 0;
    for (start, end) in spans {
        if end <= from {
            continue;
        }
        let start = start.max(from);
        let (Some(before), true) = (line.get(from..start), line.is_char_boundary(end)) else {
            continue;
        };
        out.push_str(before);
        out.push_str(HIDDEN);
        from = end;
    }
    out.push_str(line.get(from..).unwrap_or(""));
    out
}

/// How many backslashes stand right before `at`.
fn slashes(line: &str, at: usize) -> usize {
    line[..at].bytes().rev().take_while(|byte| *byte == b'\\').count()
}

/// Whether the quote at `at` ends the text that the one at `opening` began. In
/// JSON, and in JSON that is itself a text, a quote of the value stands behind
/// more backslashes, and a backslash of the value doubles.
fn closes(line: &str, opening: usize, at: usize) -> bool {
    let outer = slashes(line, opening);
    slashes(line, at) % (2 * (outer + 1)) == outer
}

/// Whether the quoted `value` is hidden, by what stands before it.
fn hides(before: &str, value: &str) -> bool {
    let named = identifiers(before).any(secret_name) && !value.is_empty() && !secret_name(value);
    named || (identifiers(before).last().is_some_and(proof_header) && proves(value))
}

/// The name of a header whose value proves who one is.
fn proof_header(word: &str) -> bool {
    word.eq_ignore_ascii_case("authorization") || word.eq_ignore_ascii_case("cookie")
}

/// Whether the value of such a header holds a token or a session, and not words
/// about it or a type: a long part with a digit.
fn proves(value: &str) -> bool {
    let mut parts = value.split([' ', ';', '=']);
    parts.any(|part| part.len() >= 8 && part.bytes().any(|byte| byte.is_ascii_digit()) && secret_value(part))
}

fn identifiers(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).filter(|word| !word.is_empty())
}

/// Every value that stands after a name such as `password`, wherever it is on
/// the line: `f(host="x", password="..")`, `password: str = ".."`, `TOKEN=..`.
/// Too much is hidden rather than too little.
fn named(line: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    // Quoted values: a secret name since the last `,`, `(` or `{`.
    let mut segment = 0;
    let mut quote: Option<(char, usize)> = None;
    for (at, c) in line.char_indices() {
        match quote {
            Some((open, start)) if c == open && closes(line, start - 1, at) => {
                let end = at - slashes(line, start - 1);
                if hides(&line[segment..start - 1], &line[start..end]) {
                    spans.push((start, end));
                }
                quote = None;
            }
            Some(_) => {}
            None if matches!(c, '"' | '\'') => quote = Some((c, at + 1)),
            None if matches!(c, ',' | '(' | '{') => segment = at + 1,
            None => {}
        }
    }
    // A value that is cut off: what is left of it is hidden.
    if let Some(('"', start)) = quote
        && line[..start - 1].trim_end_matches('\\').trim_end().ends_with([':', '='])
        && hides(&line[segment..start - 1], &line[start..])
    {
        spans.push((start, line.len()));
    }
    // Bare values, as in `.env` and YAML.
    for (at, _) in line.match_indices(['=', ':']) {
        let name = identifiers(line[..at].trim_end().trim_end_matches(['"', '\''])).last();
        let header = name.is_some_and(proof_header);
        if !header && !name.is_some_and(secret_name) {
            continue;
        }
        let rest = &line[at + 1..];
        let start = at + 1 + (rest.len() - rest.trim_start().len());
        let value = &line[start..];
        // The value of a header may be several words, as `Bearer x`.
        let stops: &[char] = if header { &[',', ')', '#', '"', '\''] } else { &[' ', ',', ')', '#'] };
        let end = value.find(stops).unwrap_or(value.len());
        let found = if header { proves(&value[..end]) } else { secret_value(&value[..end]) };
        if !value.starts_with(['"', '\'']) && found {
            spans.push((start, start + end));
        }
    }
    spans
}
