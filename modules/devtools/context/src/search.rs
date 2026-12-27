//! Finds by words: the parts of a name, its file, and words that mean the same.
//! No model and nothing sent away, so it only knows the list below.

use crate::index::Item;

const SAME: [&[&str]; 11] = [
    &["create", "add", "new", "make", "insert", "register", "place"],
    &["delete", "remove", "drop", "cancel"],
    &["update", "edit", "change", "set", "rename"],
    &["list", "all", "get", "read", "show", "recent", "mine", "find", "search"],
    &["user", "account", "customer", "member", "profile"],
    &["login", "signin", "auth", "session", "password"],
    &["pay", "payment", "charge", "invoice", "billing", "price", "refund"],
    &["order", "purchase", "cart", "checkout"],
    &["mail", "email", "message", "notify", "notification", "send"],
    &["file", "upload", "download", "storage", "blob", "image"],
    &["job", "task", "queue", "schedule", "cron", "worker"],
];

/// `PaymentService.charge_all` gives `payment`, `service`, `charge`, `all`.
pub fn words(text: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut lower = false;
    for c in text.chars() {
        if !c.is_alphanumeric() {
            out.push(String::new());
        } else {
            if c.is_uppercase() && lower {
                out.push(String::new());
            }
            if let Some(last) = out.last_mut() {
                last.extend(c.to_lowercase());
            }
        }
        lower = c.is_lowercase();
    }
    out.retain(|word| word.len() > 1);
    out.iter().map(|word| singular(word).to_owned()).collect()
}

fn singular(word: &str) -> &str {
    match word.strip_suffix('s') {
        Some(head) if head.len() > 2 && !head.ends_with('s') => head,
        _ => word,
    }
}

fn group(word: &str) -> Option<usize> {
    SAME.iter().position(|group| group.contains(&word))
}

fn score(item: &Item, asked: &[String]) -> u32 {
    let name = words(&item.name);
    let around = words(&format!("{} {}", item.file, item.detail));
    asked
        .iter()
        .map(|word| {
            if name.contains(word) {
                6
            } else if around.contains(word) {
                3
            } else if group(word).is_some_and(|g| name.iter().any(|one| group(one) == Some(g))) {
                2
            } else {
                u32::from(word.len() > 3 && name.iter().any(|one| one.starts_with(word)))
            }
        })
        .sum()
}

/// The best items first; those without a match are left out.
pub fn best<'a>(items: &'a [Item], query: &str, most: usize) -> Vec<&'a Item> {
    let asked = words(query);
    let mut found: Vec<(u32, &Item)> = items
        .iter()
        .map(|item| (score(item, &asked), item))
        .filter(|(score, _)| *score > 0)
        .collect();
    found.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    found.into_iter().take(most).map(|(_, item)| item).collect()
}
