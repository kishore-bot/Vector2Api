//! The answer of a model with a form: paragraphs, headings, lists, tables, bold
//! words and code. The marks are read here and the tags are ours, so every word
//! of the model stays text. Nothing becomes a link or a picture.

use super::html::Html;

/// Bold words and code within a line. A mark without its end stays as it is.
pub fn inline(html: &mut Html, text: &str) {
    let mut rest = text;
    while let Some(at) = rest.find(['*', '`']) {
        let (before, from) = rest.split_at(at);
        let (mark, open, close) = if from.starts_with("**") {
            ("**", "<strong>", "</strong>")
        } else if from.starts_with('`') {
            ("`", "<code>", "</code>")
        } else {
            html.text(before).text("*");
            rest = &from[1..];
            continue;
        };
        html.text(before);
        let inner = &from[mark.len()..];
        match inner.split_once(mark).filter(|(found, _)| !found.is_empty()) {
            Some((found, after)) => {
                html.raw(open).text(found).raw(close);
                rest = after;
            }
            None => {
                html.text(mark);
                rest = inner;
            }
        }
    }
    html.text(rest);
}

fn cells(line: &str) -> Vec<&str> {
    let line = line.trim();
    let line = line.strip_prefix('|').unwrap_or(line);
    line.strip_suffix('|').unwrap_or(line).split('|').map(str::trim).collect()
}

/// `|---|:--:|`: what stands between the head of a table and its rows.
fn divider(line: &str) -> bool {
    let line = line.trim();
    line.starts_with('|') && line.contains('-') && line.chars().all(|one| "|-: ".contains(one))
}

fn table(html: &mut Html, head: &str, rows: &[&str]) {
    html.raw("<div class=\"wide\"><table class=\"parts\"><tr>");
    for cell in cells(head) {
        html.raw("<th scope=\"col\">");
        inline(html, cell);
        html.raw("</th>");
    }
    html.raw("</tr>");
    for row in rows {
        html.raw("<tr>");
        for cell in cells(row) {
            html.raw("<td>");
            inline(html, cell);
            html.raw("</td>");
        }
        html.raw("</tr>");
    }
    html.raw("</table></div>");
}

/// The words of a list line, and its number when it has one.
fn item(line: &str) -> Option<(Option<u8>, &str)> {
    if let Some(words) = ["- ", "* "].iter().find_map(|mark| line.strip_prefix(mark)) {
        return Some((None, words));
    }
    let (start, words) = line.split_once(". ")?;
    let number = (start.len() < 3).then(|| start.parse().ok()).flatten()?;
    Some((Some(number), words))
}

fn end_list(html: &mut Html, open: &mut Option<bool>) {
    if let Some(numbered) = open.take() {
        html.raw(if numbered { "</ol>" } else { "</ul>" });
    }
}

pub fn formatted(html: &mut Html, text: &str) {
    let lines: Vec<&str> = text.lines().collect();
    let (mut at, mut code) = (0, false);
    // Whether the open list is numbered.
    let mut list = None;
    while let Some(line) = lines.get(at) {
        at += 1;
        let short = line.trim_start();
        if short.starts_with("```") {
            end_list(html, &mut list);
            code = !code;
            html.raw(if code { "<pre>" } else { "</pre>" });
        } else if code {
            html.text(line).raw("\n");
        } else if short.starts_with('|') && lines.get(at).is_some_and(|next| divider(next)) {
            end_list(html, &mut list);
            let rows = &lines[at + 1..];
            let count = rows.iter().take_while(|row| row.trim_start().starts_with('|')).count();
            table(html, line, &rows[..count]);
            at += 1 + count;
        } else if let Some((number, words)) = item(short) {
            if list != Some(number.is_some()) {
                end_list(html, &mut list);
                html.raw(if number.is_some() { "<ol>" } else { "<ul>" });
                list = Some(number.is_some());
            }
            html.raw("<li");
            if let Some(number) = number {
                html.attr("value", &number.to_string());
            }
            html.raw(">");
            inline(html, words);
            html.raw("</li>");
        } else if short.is_empty() {
            // A list goes on over an empty line when its next line is an item.
            if !lines.get(at).is_some_and(|next| item(next.trim_start()).is_some()) {
                end_list(html, &mut list);
            }
        } else {
            end_list(html, &mut list);
            let words = short.trim_start_matches('#');
            let heading = words.len() < short.len() && words.starts_with(' ');
            html.raw(if heading { "<h4>" } else { "<p>" });
            inline(html, if heading { words.trim() } else { line });
            html.raw(if heading { "</h4>" } else { "</p>" });
        }
    }
    end_list(html, &mut list);
    if code {
        html.raw("</pre>");
    }
}

#[cfg(test)]
mod tests {
    use super::{Html, formatted};

    fn shown(text: &str) -> String {
        let mut html = Html::new();
        formatted(&mut html, text);
        html.finish()
    }

    #[test]
    fn marks_become_our_tags_and_words_stay_text() {
        let text = shown("## Why\n**Now:** use `rate=` <b>\n\n| Route | Risk |\n|---|:--|\n| `/a` | <img src=x> |\n\nEnd");
        assert!(text.contains("<h4>Why</h4><p><strong>Now:</strong> use <code>rate=</code> &lt;b&gt;</p>"), "{text}");
        assert!(text.contains("<th scope=\"col\">Risk</th></tr><tr><td><code>/a</code></td><td>&lt;img src=x&gt;</td>"), "{text}");
        assert!(text.ends_with("</table></div><p>End</p>"), "{text}");
        for bad in ["<img", "<b>", "|"] {
            assert!(!text.contains(bad), "{bad}: {text}");
        }
    }

    #[test]
    fn a_half_answer_is_whole_markup() {
        // An answer comes in pieces: each of them must be shown as it is.
        assert_eq!(shown("a **b and `c"), "<p>a **b and `c</p>");
        assert_eq!(shown("2 * 3"), "<p>2 * 3</p>");
        assert_eq!(shown("| a | b |"), "<p>| a | b |</p>");
        assert_eq!(shown("```\nx"), "<pre>x\n</pre>");
        assert_eq!(shown("1. a\n\n2. b\n- c"), "<ol><li value=\"1\">a</li><li value=\"2\">b</li></ol><ul><li>c</li></ul>");
        assert_eq!(shown("****"), "<p>****</p>");
    }
}
