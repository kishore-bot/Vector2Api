//! Adds and removes one item of a list in `pyproject.toml` or `vector.toml`.
//! Everything that is not the item stays as it was, bytes included. Lines and
//! tables that we create carry `MARK`, so that removing the last item removes
//! only what install made.

use super::array::{insert, remove as remove_elem};
use super::spot::{Spot, header_of, locate};
use super::text::{blank_before, break_before, cut, eol_of, lines, slice};

pub const MARK: &str = "# added by vector2 install";
/// The first line of a file that install created. Removing the last item
/// deletes such a file again.
pub const CREATED: &str = "# Created by vector2 install. Removing its last module deletes this file.";

pub const DEPENDENCIES: Spot<'static> = Spot {
    table: "project",
    key: "dependencies",
};
pub const USE: Spot<'static> = Spot {
    table: "modules",
    key: "use",
};

/// A flavor's own list of modules stands in for `use`, so it changes with it.
pub const DEV_USE: Spot<'static> = Spot {
    table: "flavors.dev.modules",
    key: "use",
};

pub const UAT_USE: Spot<'static> = Spot {
    table: "flavors.uat.modules",
    key: "use",
};
pub const RELEASE_USE: Spot<'static> = Spot {
    table: "flavors.release.modules",
    key: "use",
};

/// Every list of modules of a `vector.toml` as TOML reads it, with its table:
/// `modules`, and `flavors.NAME.modules` for a flavor with a list of its own.
pub fn module_lists(text: &str) -> Result<Vec<(String, Vec<String>)>, String> {
    let all: toml::Table = text.parse().map_err(|error: toml::de::Error| format!("vector.toml: {}", error.message()))?;
    let list = |table: Option<&toml::Value>| -> Option<Vec<String>> {
        let items = table?.get("modules")?.get("use")?.as_array()?;
        Some(items.iter().filter_map(|one| one.as_str().map(str::to_owned)).collect())
    };
    let root = toml::Value::Table(all);
    let mut found: Vec<(String, Vec<String>)> = list(Some(&root)).map(|names| ("modules".to_owned(), names)).into_iter().collect();
    for (flavor, changes) in root.get("flavors").and_then(toml::Value::as_table).into_iter().flatten() {
        found.extend(list(Some(changes)).map(|names| (format!("flavors.{flavor}.modules"), names)));
    }
    Ok(found)
}

/// The items of the list, as written (without quotes).
pub fn items(text: &str, spot: &Spot) -> Result<Vec<String>, String> {
    Ok(match locate(text, spot)? {
        Some(found) => found.array.elems.into_iter().map(|elem| elem.value).collect(),
        None => Vec::new(),
    })
}

/// The text with `value` in the list. `text` is `None` when the file does not
/// exist: the file is then created. The caller checks that the item is not
/// there yet.
pub fn add(text: Option<&str>, spot: &Spot, value: &str) -> Result<String, String> {
    let Some(text) = text else {
        return Ok(format!(
            "{CREATED}\n[{}]  {MARK}\n{} = [\"{value}\"]  {MARK}\n",
            spot.table, spot.key
        ));
    };
    let eol = eol_of(text);
    if let Some(found) = locate(text, spot)? {
        return Ok(insert(text, &found.array, value, eol));
    }
    let key_line = format!("{} = [\"{value}\"]  {MARK}", spot.key);
    if let Some(header) = header_of(text, spot.table) {
        // The key goes right under its table line.
        return Ok(if header.next == text.len() && header.end == header.next {
            format!("{text}{eol}{key_line}")
        } else {
            format!("{}{key_line}{eol}{}", &text[..header.next], &text[header.next..])
        });
    }
    // No table yet: a blank line (or the break that ends the last line), then the table.
    let prefix = if text.is_empty() { "" } else { eol };
    let closing = if text.is_empty() || text.ends_with('\n') { eol } else { "" };
    Ok(format!(
        "{text}{prefix}[{}]  {MARK}{eol}{key_line}{closing}",
        spot.table
    ))
}

/// The text without the items that `matches` accepts. `Ok(None)` means the
/// file is one that install created and holds nothing else: delete it.
pub fn remove(text: &str, spot: &Spot, matches: &dyn Fn(&str) -> bool) -> Result<Option<String>, String> {
    let mut text = text.to_string();
    while let Some(found) = locate(&text, spot)? {
        let Some(index) = found.array.elems.iter().position(|e| matches(&e.value)) else {
            break;
        };
        text = remove_elem(&text, &found.array, index);
    }
    if let Some(found) = locate(&text, spot)?
        && found.array.elems.is_empty()
        && slice(&text, &found.key_line).contains(MARK)
    {
        let header = found.header;
        text = cut(&text, &found.key_line);
        text = drop_created_header(&text, spot, header.start)?;
    }
    Ok(if created_only(&text) { None } else { Some(text) })
}

/// Removes the table line when install made it and its body is blank.
fn drop_created_header(text: &str, spot: &Spot, header_at: usize) -> Result<String, String> {
    let Some(header) = header_of(text, spot.table) else {
        return Ok(text.to_string());
    };
    if header.start != header_at || !slice(text, &header).contains(MARK) {
        return Ok(text.to_string());
    }
    let body_empty = lines(text)
        .iter()
        .filter(|line| line.start >= header.next)
        .take_while(|line| !slice(text, line).trim_start().starts_with('['))
        .all(|line| slice(text, line).trim().is_empty());
    if !body_empty {
        return Ok(text.to_string());
    }
    let was_last = header.next == text.len() && header.end == header.next;
    let mut out = cut(text, &header);
    if !was_last && blank_before(text, header.start) {
        // The blank line that install put before the table.
        let from = break_before(text, header.start);
        out.replace_range(from..header.start, "");
    }
    Ok(out)
}

/// True when every line is ours: the created-file line, or a line with `MARK`.
fn created_only(text: &str) -> bool {
    if !text.starts_with(CREATED) {
        return false;
    }
    text.split('\n')
        .map(|line| line.trim_end_matches('\r'))
        .all(|line| line.trim().is_empty() || line == CREATED || line.contains(MARK))
}

#[cfg(test)]
mod tests {
    use super::{DEPENDENCIES, MARK, USE, add, items, remove};

    fn gone(text: &str, value: &str) -> Option<String> {
        remove(text, &USE, &|v| v == value).unwrap()
    }

    #[test]
    fn creates_a_missing_file_and_deletes_it_again() {
        let made = add(None, &USE, "csv").unwrap();
        assert_eq!(items(&made, &USE).unwrap(), vec!["csv"]);
        assert_eq!(gone(&made, "csv"), None);
    }

    #[test]
    fn adds_a_missing_table_and_removes_it_again() {
        for text in ["", "name = \"x\"\n", "name = \"x\"", "name = \"x\"\r\n"] {
            let grown = add(Some(text), &USE, "csv").unwrap();
            assert!(grown.contains(MARK), "{grown:?}");
            assert_eq!(gone(&grown, "csv").as_deref(), Some(text), "for {text:?}");
        }
    }

    #[test]
    fn adds_a_missing_key_under_its_table_and_removes_it_again() {
        let text = "[modules]\r\n# keep me\r\n";
        let grown = add(Some(text), &USE, "csv").unwrap();
        assert_eq!(gone(&grown, "csv").as_deref(), Some(text));
    }

    #[test]
    fn existing_empty_list_comes_back_as_it_was() {
        let text = "[modules]\nuse = []\n";
        let grown = add(Some(text), &USE, "csv").unwrap();
        assert_eq!(grown, "[modules]\nuse = [\"csv\"]\n");
        assert_eq!(gone(&grown, "csv").as_deref(), Some(text));
    }

    #[test]
    fn adds_to_a_dependency_list_of_several_lines() {
        let text = "[project]\nname = \"app\"\ndependencies = [\n    \"uvloop==0.24.0\", # the loop\n]\n";
        let grown = add(Some(text), &DEPENDENCIES, "vector2api-csv==1.0.0").unwrap();
        let back = remove(&grown, &DEPENDENCIES, &|v| v.starts_with("vector2api-csv")).unwrap();
        assert_eq!(back.as_deref(), Some(text));
    }

    #[test]
    fn items_read_without_changing_anything() {
        let text = "[modules]\nuse = [\"a\", \"b\"]\n";
        assert_eq!(items(text, &USE).unwrap(), vec!["a", "b"]);
        assert!(items("", &USE).unwrap().is_empty());
    }
}
