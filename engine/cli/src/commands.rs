//! The words of a command of a module. The option that names the entry (for
//! example `--database`) is taken out, so the module gets the rest.

/// Takes `option VALUE` or `option=VALUE` out of `words`. Gives the entry (empty
/// when the option is not given) and the other words, in their order.
///
/// # Errors
/// The option has no value, or it is given twice.
pub fn take_entry(words: &[String], option: Option<&str>) -> Result<(String, Vec<String>), String> {
    let Some(option) = option else {
        return Ok((String::new(), words.to_vec()));
    };
    let mut entry: Option<String> = None;
    let mut rest = Vec::with_capacity(words.len());
    let mut iter = words.iter();
    while let Some(word) = iter.next() {
        let value = if word == option {
            Some(iter.next().cloned().ok_or_else(|| format!("{option} needs a value"))?)
        } else {
            word.strip_prefix(option)
                .and_then(|tail| tail.strip_prefix('='))
                .map(str::to_owned)
        };
        match value {
            Some(value) if entry.is_some() => {
                return Err(format!("{option} is given twice. Give it once. ({value})"));
            }
            Some(value) => entry = Some(value),
            None => rest.push(word.clone()),
        }
    }
    Ok((entry.unwrap_or_default(), rest))
}

#[cfg(test)]
mod tests {
    use super::take_entry;

    fn words(text: &str) -> Vec<String> {
        text.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn the_option_is_taken_out_in_both_forms() {
        let (entry, rest) = take_entry(&words("status --database logs"), Some("--database")).expect("ok");
        assert_eq!((entry.as_str(), rest), ("logs", words("status")));
        let (entry, rest) = take_entry(&words("--database=main apply"), Some("--database")).expect("ok");
        assert_eq!((entry.as_str(), rest), ("main", words("apply")));
    }

    #[test]
    fn without_the_option_the_entry_is_empty_and_the_words_stay() {
        assert_eq!(take_entry(&words("status"), None), Ok((String::new(), words("status"))));
        assert_eq!(take_entry(&words("status --database x"), None).expect("ok").1, words("status --database x"));
        assert_eq!(take_entry(&words("status"), Some("--database")).expect("ok").0, "");
    }

    #[test]
    fn a_missing_or_repeated_value_is_an_error() {
        assert!(take_entry(&words("status --database"), Some("--database")).is_err());
        assert!(take_entry(&words("--database a --database=b"), Some("--database")).is_err());
        // A longer option with the same start is not the entry option.
        let (entry, rest) = take_entry(&words("--databases x"), Some("--database")).expect("ok");
        assert_eq!((entry.as_str(), rest), ("", words("--databases x")));
    }
}
