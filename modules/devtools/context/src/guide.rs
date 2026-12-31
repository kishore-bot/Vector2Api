//! The tool `guide`: the right way for this version, from the docs, whose examples are
//! tested. An agent that writes from memory writes another framework.

include!(concat!(env!("OUT_DIR"), "/pages.rs"));

/// Characters of one answer: a page start with its first example, or one section.
const MOST: usize = 5_000;
const OTHERS: usize = 6;

fn words(text: &str) -> Vec<String> {
    let parts = text.split(|letter: char| !letter.is_alphanumeric()).filter(|word| word.len() > 1);
    // `jobs` finds `job`.
    parts.map(|word| word.to_lowercase()).map(|word| word.strip_suffix('s').map(str::to_owned).unwrap_or(word)).collect()
}

/// The parts of a page: the start, then each `## `, with its title.
fn sections(page: &str) -> Vec<(&str, &str)> {
    let mut starts = vec![0];
    starts.extend(page.match_indices("\n## ").map(|(at, _)| at + 1));
    let ends = starts.iter().skip(1).copied().chain([page.len()]);
    let parts: Vec<&str> = starts.iter().zip(ends).map(|(from, to)| &page[*from..to]).collect();
    parts.into_iter().map(|part| (part.lines().next().unwrap_or("").trim_start_matches(['#', ' ']), part)).collect()
}

fn score(name: &str, page: &str, asked: &[String]) -> usize {
    let (named, titles) = (words(name), sections(page).into_iter().flat_map(|one| words(one.0)).collect::<Vec<_>>());
    let text = words(page);
    let one = |word: &String| {
        let said = text.iter().filter(|other| *other == word).count().min(5);
        20 * usize::from(named.contains(word)) + 6 * usize::from(titles.contains(word)) + said
    };
    asked.iter().map(one).sum()
}

pub(crate) fn answer(topic: &str) -> String {
    let asked = words(topic);
    let names = || PAGES.iter().map(|page| page.0).collect::<Vec<_>>().join(", ");
    if asked.is_empty() {
        return format!("Ask for a topic, such as `jobs`, `login passkey` or `upload a file`. Pages: {}", names());
    }
    let mut found: Vec<(usize, &str, &str)> =
        PAGES.iter().map(|(name, page)| (score(name, page, &asked), *name, *page)).filter(|one| one.0 > 0).collect();
    found.sort_by_key(|one| std::cmp::Reverse(one.0));
    let Some((_, name, page)) = found.first() else {
        return format!("No page speaks of that. Pages: {}", names());
    };
    // The one section whose title says it, else the start of the page.
    let parts = sections(page);
    let named = words(name);
    let rest: Vec<&String> = asked.iter().filter(|word| !named.contains(word)).collect();
    let hits = |title: &str| {
        let title = words(title);
        rest.iter().filter(|word| title.contains(word)).count()
    };
    let best = parts.iter().skip(1).max_by_key(|part| hits(part.0)).filter(|part| !rest.is_empty() && hits(part.0) > 0);
    let mut out = format!("From docs/{name}.md of this version:\n\n");
    match best {
        Some(part) => out.push_str(part.1),
        // Whole sections, as long as they fit.
        None => {
            for part in &parts {
                if out.len() + part.1.len() > MOST && out.len() > 200 {
                    break;
                }
                out.push_str(part.1);
            }
        }
    }
    let titles: Vec<&str> = parts.iter().skip(1).map(|part| part.0).collect();
    let others: Vec<&str> = found.iter().skip(1).take(OTHERS).map(|one| one.1).collect();
    out.push_str(&format!("\n\nMore on this page: {}. Other pages: {}.", titles.join("; "), others.join(", ")));
    out
}
