//! The address lists of `From`, `To` and `Cc`. The line is taken apart first and
//! only the shown name is decoded after, so that an encoded `<`, `,` or `@`
//! can never make an address.

use super::words;

const MAX_ADDRESS: usize = 320;

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Address {
    pub(super) name: String,
    pub(super) address: String,
}

#[derive(Default)]
struct Item {
    /// What stands outside of `<...>`, with its quotes.
    outside: String,
    angle: Option<String>,
}

impl Item {
    fn finish(self) -> Option<Address> {
        let (name, address) = match self.angle {
            Some(angle) => (self.outside, angle),
            None => (String::new(), self.outside),
        };
        let address = address.trim();
        let bad = |c: char| c.is_whitespace() || c.is_control() || matches!(c, '<' | '>' | ',' | ';');
        if address.len() > MAX_ADDRESS || !address.contains('@') || address.contains(bad) {
            return None;
        }
        Some(Address { name: shown(name.trim()), address: address.to_owned() })
    }
}

fn shown(name: &str) -> String {
    let Some(inner) = name.strip_prefix('"').and_then(|rest| rest.strip_suffix('"')) else {
        return words::decode(name);
    };
    let mut out = String::new();
    let mut letters = inner.chars();
    while let Some(letter) = letters.next() {
        match letter {
            '\\' => out.extend(letters.next()),
            _ => out.push(letter),
        }
    }
    words::decode(&out)
}

/// At most `most` addresses. What is no address is left out.
pub(super) fn list(line: &str, most: usize) -> Vec<Address> {
    let mut found = Vec::new();
    let mut item = Item::default();
    let (mut quoted, mut escaped, mut comment, mut angle) = (false, false, 0_usize, false);
    for letter in line.chars().chain([',']) {
        let plain = !quoted && comment == 0;
        if escaped {
            escaped = false;
        } else if letter == '\\' && (quoted || comment > 0) {
            escaped = true;
        } else if letter == '"' && comment == 0 {
            quoted = !quoted;
        } else if letter == '(' && !quoted {
            comment += 1;
            continue;
        } else if letter == ')' && !quoted && comment > 0 {
            comment -= 1;
            continue;
        } else if letter == '<' && plain && !angle {
            angle = true;
            // A second `<...>` in one item joins the outer text, which is no address.
            if item.angle.is_none() {
                item.angle = Some(String::new());
                continue;
            }
        } else if letter == '>' && plain && angle {
            angle = false;
            continue;
        } else if letter == ':' && plain && !angle {
            // The name of a group, `team: a@x, b@x;`.
            item = Item::default();
            continue;
        } else if matches!(letter, ',' | ';') && plain && !angle {
            found.extend(std::mem::take(&mut item).finish());
            if found.len() >= most {
                break;
            }
            continue;
        }
        if comment > 0 {
            continue;
        }
        match (&mut item.angle, angle) {
            (Some(inside), true) => inside.push(letter),
            (None, _) => item.outside.push(letter),
            // What follows `>` is not part of the name.
            (Some(_), false) => {}
        }
    }
    found
}
