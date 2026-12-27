//! The text of a `db.fixed/1` statement. It is a constant of a module, so these
//! checks find mistakes of its author at the start; they are not there to make a
//! text of a client safe, which never comes here. Nothing is looked for inside
//! quotes and comments.

/// A checked text: `:tenant` is now the parameter after the last of the module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Text {
    pub sql: String,
    /// The parameters of the module, `$1` to `$params`.
    pub params: u16,
    /// Anything but a plain `SELECT` runs in a write transaction.
    pub writes: bool,
}

const FIRST: [&str; 6] = ["SELECT", "INSERT", "UPDATE", "DELETE", "MERGE", "WITH"];
const MARKER: &str = ":tenant";
/// The most parameters of one statement; far above any real one.
const MOST: u16 = 1_000;

/// What the scan of a text finds outside its quotes.
struct Found {
    markers: Vec<usize>,
    numbers: Vec<u16>,
}

const BACKSLASH: &str = "a backslash is not allowed; pass such a text as a parameter";

/// The place after the comment that starts at `from`, or None when none does.
/// As PostgreSQL: `/* */` may hold another one, `--` ends with its line.
fn comment_end(bytes: &[u8], from: usize) -> Result<Option<usize>, String> {
    let pair = |at: usize| bytes.get(at..at + 2);
    if pair(from) == Some(b"--") {
        let line = bytes[from..].iter().position(|byte| matches!(byte, b'\n' | b'\r'));
        return Ok(Some(line.map_or(bytes.len(), |end| from + end)));
    }
    if pair(from) != Some(b"/*") {
        return Ok(None);
    }
    let (mut at, mut depth) = (from + 2, 1_u32);
    while depth > 0 {
        match pair(at) {
            Some(b"*/") => (at, depth) = (at + 2, depth - 1),
            Some(b"/*") => (at, depth) = (at + 2, depth + 1),
            Some(_) => at += 1,
            None => return Err("a comment is not closed".into()),
        }
    }
    Ok(Some(at))
}

/// Checks a schema step. PostgreSQL itself takes one statement for each.
///
/// # Errors
/// The step cannot run inside the transaction of a migration, or has no name.
pub fn ddl(name: &str, sql: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > 64 || !name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_') {
        return Err("give the step a name of letters, digits and _, at most 64".into());
    }
    let mut words = sql.split(|c: char| !c.is_ascii_alphabetic()).filter(|word| !word.is_empty());
    let first = words.next().unwrap_or_default().to_ascii_uppercase();
    if first.is_empty() || ["BEGIN", "COMMIT", "ROLLBACK", "END", "START", "ABORT", "SAVEPOINT", "RELEASE"].contains(&first.as_str()) {
        return Err("write one change of the schema; the migration opens and ends the transaction".into());
    }
    if words.any(|word| word.eq_ignore_ascii_case("CONCURRENTLY")) {
        return Err("remove CONCURRENTLY: a step runs in a transaction, where it cannot be used".into());
    }
    Ok(())
}

fn scan(sql: &str) -> Result<Found, String> {
    let bytes = sql.as_bytes();
    let mut found = Found { markers: Vec::new(), numbers: Vec::new() };
    let mut quote = None;
    let mut at = 0;
    while at < bytes.len() {
        let (byte, next) = (bytes[at], bytes.get(at + 1).copied());
        at += 1;
        if let Some(open) = quote {
            // An `E'..\'..'` text would end elsewhere than this scan thinks.
            if byte == b'\\' {
                return Err(BACKSLASH.into());
            }
            if byte == open {
                quote = None;
            }
            continue;
        }
        if let Some(end) = comment_end(bytes, at - 1)? {
            at = end;
            continue;
        }
        match byte {
            b'\'' | b'"' => quote = Some(byte),
            b';' => return Err("write one statement, without a semicolon".into()),
            b'\\' => return Err(BACKSLASH.into()),
            b'$' => {
                let digits = bytes[at..].iter().take_while(|byte| byte.is_ascii_digit()).count();
                let number = sql[at..at + digits].parse::<u16>().ok().filter(|number| (1..=MOST).contains(number));
                let number = number.ok_or_else(|| "write parameters as $1, $2 and so on; dollar quotes are not allowed".to_owned())?;
                found.numbers.push(number);
                at += digits;
            }
            // A cast, such as `x::text`.
            b':' if next == Some(b':') => at += 1,
            b':' if sql[at - 1..].starts_with(MARKER) => {
                let after = bytes.get(at - 1 + MARKER.len()).copied();
                if !after.is_some_and(|byte| byte.is_ascii_alphanumeric() || byte == b'_') {
                    found.markers.push(at - 1);
                    at += MARKER.len() - 1;
                }
            }
            _ => {}
        }
    }
    if quote.is_some() {
        return Err("a quote is not closed".into());
    }
    Ok(found)
}

/// # Errors
/// The text is not one allowed statement. The message says what to change.
pub fn read(sql: &str, tenant: bool) -> Result<Text, String> {
    let sql = sql.trim();
    let first: String = sql.chars().take_while(char::is_ascii_alphabetic).collect::<String>().to_ascii_uppercase();
    if !FIRST.contains(&first.as_str()) {
        return Err(format!("start the statement with one of {}", FIRST.join(", ")));
    }
    let found = scan(sql)?;
    let params = found.numbers.iter().copied().max().unwrap_or(0);
    if let Some(gap) = (1..=params).find(|number| !found.numbers.contains(number)) {
        return Err(format!("${gap} is missing: number the parameters without a gap"));
    }
    if tenant && found.markers.is_empty() {
        return Err(format!(
            "the text has no {MARKER}: add the tenant to its condition, or say tenant = false (`no_tenant`) on purpose"
        ));
    }
    if !tenant && !found.markers.is_empty() {
        return Err(format!("the text has {MARKER}, so it cannot say tenant = false"));
    }
    let bound = format!("${}", params + 1);
    let mut out = String::with_capacity(sql.len());
    let mut done = 0;
    for at in found.markers {
        out.push_str(&sql[done..at]);
        out.push_str(&bound);
        done = at + MARKER.len();
    }
    out.push_str(&sql[done..]);
    Ok(Text { sql: out, params, writes: first != "SELECT" })
}

/// Words that may stand before a bracket and call nothing.
const NO_CALL: [&str; 26] = [
    "ALL", "AND", "ANY", "AS", "BY", "CASE", "ELSE", "EXCEPT", "EXISTS", "FROM", "IN", "INTERSECT", "JOIN", "LATERAL",
    "LIMIT", "NOT", "OFFSET", "ON", "OR", "OVER", "SELECT", "SOME", "THEN", "UNION", "WHEN", "WHERE",
];
/// Functions of PostgreSQL that cannot write. Those of PostGIS start with `ST_`.
const PURE: [&str; 38] = [
    "ABS", "ARRAY_AGG", "AVG", "CEIL", "COALESCE", "COUNT", "EXP", "FLOOR", "FORMAT_TYPE", "GREATEST", "JSONB_AGG",
    "JSONB_BUILD_ARRAY", "JSONB_BUILD_OBJECT", "LEAST", "LEFT", "LENGTH", "LN", "LOWER", "MAX", "MIN", "NOW", "NULLIF",
    "PLAINTO_TSQUERY", "RANK", "ROUND", "ROW_NUMBER", "SQRT", "STRING_AGG", "SUBSTRING", "SUM", "TO_JSONB",
    "TO_REGCLASS", "TO_TSVECTOR", "TRIM", "TS_RANK", "TS_RANK_CD", "UPPER", "WEBSEARCH_TO_TSQUERY",
];

/// Whether a text that [`read`] took surely changes no row, so that a run of it
/// leaves the kept answers of `@cached` alone. A `SELECT` alone says nothing: it
/// may call a function that writes. So every call must be a known one, and what
/// is not known counts as a write.
#[must_use]
pub fn only_reads(sql: &str) -> bool {
    // Comments are rare in such a text, and no proof is needed for them.
    if sql.contains("--") || sql.contains("/*") {
        return false;
    }
    let mut rest = sql.trim_start();
    // The word before the place, in large letters; "" when there is none, and
    // `?` when it can name any function: in quotes, or after a dot.
    let mut word = String::new();
    let mut dot = false;
    let mut first = true;
    while let Some(c) = rest.chars().next() {
        if c.is_alphanumeric() || c == '_' {
            let end = rest.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(rest.len());
            word = rest[..end].to_ascii_uppercase();
            rest = &rest[end..];
            // `SELECT .. INTO` makes a table.
            if (std::mem::take(&mut first) && word != "SELECT") || word == "INTO" {
                return false;
            }
            if std::mem::take(&mut dot) {
                word = "?".into();
            }
            continue;
        }
        rest = &rest[c.len_utf8()..];
        if c == '\'' || c == '"' {
            let Some(end) = rest.find(c) else { return false };
            rest = &rest[end + 1..];
            word = "?".into();
            dot = false;
        } else if c == '(' {
            let known = word.is_empty()
                || word.starts_with("ST_")
                || NO_CALL.contains(&word.as_str())
                || PURE.contains(&word.as_str());
            if !known {
                return false;
            }
            word.clear();
        } else if !c.is_whitespace() {
            word.clear();
            dot = c == '.';
        }
    }
    !first
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tenant_is_the_parameter_after_the_last() {
        let text = read("SELECT id FROM t WHERE tenant = :tenant AND a = $1 AND b = :tenant", true).unwrap();
        assert_eq!(text.sql, "SELECT id FROM t WHERE tenant = $2 AND a = $1 AND b = $2");
        assert_eq!((text.params, text.writes), (1, false));
    }

    #[test]
    fn casts_quotes_and_longer_names_are_not_the_marker() {
        let sql = "UPDATE t SET a = ':tenant', b = x::tenant, c = y[1:tenant_end] WHERE t = :tenant";
        let text = read(sql, true).unwrap();
        assert_eq!(text.sql, "UPDATE t SET a = ':tenant', b = x::tenant, c = y[1:tenant_end] WHERE t = $1");
        assert!(text.writes);
    }

    #[test]
    fn a_text_without_the_tenant_is_refused_unless_said() {
        assert!(read("SELECT 1 FROM t", true).is_err());
        assert!(read("SELECT 1 FROM t", false).is_ok());
        assert!(read("SELECT 1 FROM t WHERE a = :tenant", false).is_err());
        assert!(read("SELECT ':tenant' FROM t", true).is_err());
    }

    #[test]
    fn the_marker_is_not_looked_for_in_comments() {
        let sql = "SELECT 1 -- :tenant; $9 '\n FROM t /* :tenant /* ' */ ; */ WHERE t = :tenant";
        let text = read(sql, true).unwrap();
        assert_eq!(text.sql, "SELECT 1 -- :tenant; $9 '\n FROM t /* :tenant /* ' */ ; */ WHERE t = $1");
        assert_eq!(text.params, 0);
        for sql in ["SELECT 1 -- :tenant", "SELECT 1 /* :tenant */"] {
            assert!(read(sql, true).is_err(), "{sql}");
        }
    }

    #[test]
    fn a_step_that_cannot_run_in_a_transaction_is_refused() {
        assert!(ddl("vector", "CREATE EXTENSION IF NOT EXISTS vector").is_ok());
        for sql in ["CREATE INDEX CONCURRENTLY i ON t (a)", "commit", ""] {
            assert!(ddl("a", sql).is_err(), "{sql}");
        }
        assert!(ddl("a b", "CREATE TABLE t ()").is_err());
    }

    #[test]
    fn a_text_only_reads_when_every_call_is_a_known_one() {
        for sql in [
            "SELECT * FROM parks WHERE id = $1",
            "SELECT t.\"id\"::text, ST_AsGeoJSON(t.\"shape\", 9) FROM \"parks\" AS t WHERE (t.a = $1 OR t.b IN ($2, $3))",
            "SELECT n.id FROM (SELECT count(*) AS id FROM parks) AS n",
            "SELECT 'delete_all(' FROM parks",
        ] {
            assert!(only_reads(sql), "{sql}");
        }
        for sql in [
            "UPDATE parks SET a = 1",
            "WITH gone AS (DELETE FROM parks RETURNING id) SELECT id FROM gone",
            "SELECT delete_all()",
            "SELECT delete_all ()",
            "SELECT \"count\"(1)",
            "SELECT mine.count(1)",
            "SELECT mine . \"count\" (1)",
            "SELECT nextval('s')",
            "SELECT * INTO copy FROM parks",
            "SELECT * INTO\"copy\" FROM parks",
            "SELECT 1 /* ' */ , delete_all() /* ' */",
            "SELECT \u{17f}t_run()",
            "",
        ] {
            assert!(!only_reads(sql), "{sql}");
        }
    }

    #[test]
    fn only_one_plain_statement() {
        for sql in [
            "DROP TABLE t",
            "SELECT 1; DELETE FROM t",
            "SELECT /* x",
            "SELECT /* /* x */ 1",
            "SELECT $$x$$",
            "SELECT E'\\''",
            "SELECT $2",
            "SELECT 'x",
        ] {
            assert!(read(sql, false).is_err(), "{sql}");
        }
    }
}
