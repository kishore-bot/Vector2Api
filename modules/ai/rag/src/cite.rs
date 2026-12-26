//! A source of an answer counts only when the answer cites it: `[2]`. Numbers
//! that no excerpt has are removed from the text.

/// The clean text and the cited numbers, from 1, in the order of their first use.
pub(crate) fn check(text: &str, count: usize) -> (String, Vec<usize>) {
    let mut clean = String::with_capacity(text.len());
    let mut used: Vec<usize> = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        clean.push_str(&rest[..open]);
        rest = &rest[open..];
        let digits = rest[1..].bytes().take_while(u8::is_ascii_digit).count();
        if !(1..=4).contains(&digits) || rest.as_bytes().get(1 + digits) != Some(&b']') {
            clean.push('[');
            rest = &rest[1..];
            continue;
        }
        let number: usize = rest[1..=digits].parse().unwrap_or(0);
        if (1..=count).contains(&number) {
            clean.push_str(&rest[..digits + 2]);
            if !used.contains(&number) {
                used.push(number);
            }
        }
        rest = &rest[digits + 2..];
    }
    clean.push_str(rest);
    (clean, used)
}

#[cfg(test)]
mod tests {
    use super::check;

    #[test]
    fn only_cited_excerpts_count() {
        assert_eq!(check("Yes [2], and [2][1].", 3), ("Yes [2], and [2][1].".into(), vec![2, 1]));
        assert_eq!(check("No source here.", 3), ("No source here.".into(), Vec::new()));
    }

    #[test]
    fn an_invented_number_is_removed() {
        assert_eq!(check("A [7] b [0] c [1]", 1), ("A  b  c [1]".into(), vec![1]));
        assert_eq!(check("[a] [12345] [é] [", 1), ("[a] [12345] [é] [".into(), Vec::new()));
    }
}
