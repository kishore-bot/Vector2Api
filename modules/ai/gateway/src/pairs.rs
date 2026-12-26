//! Reads one entry of settings: the `[key, value]` pairs of text, checked. Every
//! message names the section and the key to change.

/// One section of settings, such as `[ai.logs]`.
pub(crate) struct Pairs<'a> {
    pub(crate) here: String,
    items: &'a [(String, String)],
}

impl<'a> Pairs<'a> {
    pub(crate) fn new(entry: &str, items: &'a [(String, String)]) -> Self {
        let here = if entry.is_empty() { "[ai]".to_owned() } else { format!("[ai.{entry}]") };
        Self { here, items }
    }

    pub(crate) fn get(&self, key: &str) -> Option<&'a str> {
        self.items.iter().find(|(name, _)| name == key).map(|(_, value)| value.as_str())
    }

    /// Refuses a key that is not in `known`. A key the module does not use yet gets its reason.
    pub(crate) fn check_keys(&self, known: &[&str], later: &[(&str, &str)]) -> Result<(), String> {
        for (key, _) in self.items {
            if known.contains(&key.as_str()) {
                continue;
            }
            if let Some((_, why)) = later.iter().find(|(name, _)| name == key) {
                return Err(format!("{}: {why}", self.here));
            }
            return Err(format!("{}: unknown key {key}; remove it", self.here));
        }
        Ok(())
    }

    /// A whole number from `min` to `max`. Missing means `default`.
    pub(crate) fn int(&self, key: &str, default: u64, min: u64, max: u64) -> Result<u64, String> {
        let Some(text) = self.get(key) else { return Ok(default) };
        let number: u64 = text
            .parse()
            .map_err(|_| format!("{}: {key} must be a whole number from {min} to {max}", self.here))?;
        if !(min..=max).contains(&number) {
            return Err(format!("{}: {key} must be from {min} to {max}", self.here));
        }
        Ok(number)
    }

    /// A whole number from `min` to `max`, or none when the key is not set.
    pub(crate) fn optional_int(&self, key: &str, min: u64, max: u64) -> Result<Option<u64>, String> {
        match self.get(key) {
            None => Ok(None),
            Some(_) => self.int(key, 0, min, max).map(Some),
        }
    }
}
