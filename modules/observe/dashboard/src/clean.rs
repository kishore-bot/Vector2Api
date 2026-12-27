//! Text of the app is data: nothing in it may move the cursor, change a color
//! or turn the line around.

/// The longest text of one field.
const MOST: usize = 512;

/// Printable ASCII stays. Control characters are taken out; every other sign
/// becomes `?`, so one character is one column.
pub(crate) fn text(raw: &str) -> String {
    let mut clean = String::new();
    let mut chars = raw.chars();
    while let Some(found) = chars.next() {
        if found == '\u{1b}' {
            // ESC [ ... letter goes as a whole. Other forms lose only the ESC.
            let mut ahead = chars.clone();
            if ahead.next() == Some('[') {
                for part in ahead.by_ref() {
                    if ('@'..='~').contains(&part) {
                        break;
                    }
                }
                chars = ahead;
            }
        } else if found == '\t' {
            clean.push(' ');
        } else if found.is_ascii_graphic() || found == ' ' {
            clean.push(found);
        } else if !found.is_control() && !turns(found) {
            clean.push('?');
        }
        if clean.len() >= MOST {
            break;
        }
    }
    clean
}

/// Marks that change the direction of the text, and marks that take no place.
fn turns(found: char) -> bool {
    matches!(found, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}
