//! Cuts a text into chunks: by paragraphs, then sentences, then words, with an
//! overlap, never inside a character. Every chunk is at most `most` bytes.

/// Where a piece may end, from the best to the last resort.
#[derive(Clone, Copy)]
enum Level {
    Paragraph,
    Sentence,
    Word,
    Character,
}

impl Level {
    fn finer(self) -> Self {
        match self {
            Self::Paragraph => Self::Sentence,
            Self::Sentence => Self::Word,
            Self::Word | Self::Character => Self::Character,
        }
    }
}

/// The places after which a piece of `text` ends, at this level.
fn ends(text: &str, level: Level) -> Vec<usize> {
    let mut found = Vec::new();
    let mut before = ' ';
    for (at, now) in text.char_indices() {
        let end = at + now.len_utf8();
        let here = match level {
            Level::Paragraph => now == '\n' && before == '\n',
            Level::Sentence => {
                now == '\n' || matches!(now, '。' | '！' | '？') || (now.is_whitespace() && matches!(before, '.' | '!' | '?'))
            }
            Level::Word => now.is_whitespace(),
            Level::Character => true,
        };
        if here {
            found.push(end);
        }
        before = now;
    }
    if found.last() != Some(&text.len()) {
        found.push(text.len());
    }
    found
}

/// Pieces that cover `text` without a gap, each at most `room` bytes.
fn pieces<'a>(text: &'a str, room: usize, level: Level, out: &mut Vec<&'a str>) {
    let mut from = 0;
    for end in ends(text, level) {
        let piece = &text[from..end];
        if piece.len() <= room || matches!(level, Level::Character) {
            out.push(piece);
        } else {
            pieces(piece, room, level.finer(), out);
        }
        from = end;
    }
}

/// Where the next chunk starts: at most `overlap` bytes before `end`, at the
/// start of a word when there is one.
fn overlap_start(text: &str, end: usize, overlap: usize) -> usize {
    let mut from = end.saturating_sub(overlap);
    while !text.is_char_boundary(from) {
        from += 1;
    }
    if from == 0 || from >= end || text[..from].ends_with(char::is_whitespace) {
        return from;
    }
    text[from..end].find(char::is_whitespace).map_or(from, |space| {
        let after = from + space;
        after + text[after..end].chars().next().map_or(0, char::len_utf8)
    })
}

/// `most` is at least 64 and `overlap` at most half of it: the settings say so.
pub(crate) fn split(text: &str, most: usize, overlap: usize) -> Vec<&str> {
    let mut parts = Vec::new();
    pieces(text, most - overlap, Level::Paragraph, &mut parts);
    let mut chunks = Vec::new();
    let (mut start, mut end) = (0, 0);
    for part in parts {
        if end + part.len() - start > most {
            let chunk = text[start..end].trim();
            if !chunk.is_empty() {
                chunks.push(chunk);
            }
            start = overlap_start(text, end, overlap);
        }
        end += part.len();
    }
    let rest = text[start..end].trim();
    if !rest.is_empty() {
        chunks.push(rest);
    }
    chunks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_text_is_one_chunk() {
        assert_eq!(split("One. Two.", 64, 16), ["One. Two."]);
        assert!(split(" \n\n ", 64, 16).is_empty());
    }

    #[test]
    fn chunks_keep_their_limit_and_overlap() {
        let text = "Alpha beta gamma delta. ".repeat(40);
        let chunks = split(&text, 100, 30);
        assert!(chunks.len() > 5);
        assert!(chunks.iter().all(|chunk| chunk.len() <= 100));
        for pair in chunks.windows(2) {
            let last = pair[0].split_whitespace().last().unwrap_or_default();
            assert!(pair[1].contains(last), "no overlap");
        }
    }

    #[test]
    fn paragraphs_stay_together() {
        let text = format!("{}\n\n{}", "a".repeat(50), "b".repeat(50));
        assert_eq!(split(&text, 64, 0), ["a".repeat(50), "b".repeat(50)]);
    }

    #[test]
    fn a_character_of_many_bytes_is_never_cut() {
        for text in ["日本語".repeat(100), "a🎉".repeat(100), "é".repeat(500)] {
            for most in [64, 65, 66, 67] {
                let chunks = split(&text, most, 17);
                assert!(chunks.iter().all(|chunk| chunk.len() <= most && text.contains(chunk)));
                assert!(chunks.iter().map(|chunk| chunk.len()).sum::<usize>() >= text.len());
            }
        }
    }
}
