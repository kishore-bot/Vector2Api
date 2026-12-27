//! The changed lines of two small texts, for `--dry-run`.

/// Lines that go start with `-`, lines that come with `+`, each with its number.
pub(super) fn changes(before: &str, after: &str) -> String {
    let old: Vec<&str> = before.lines().collect();
    let new: Vec<&str> = after.lines().collect();
    // Longest common lines from each pair of places to the end.
    let mut common = vec![vec![0usize; new.len() + 1]; old.len() + 1];
    for i in (0..old.len()).rev() {
        for j in (0..new.len()).rev() {
            common[i][j] = if old[i] == new[j] {
                common[i + 1][j + 1] + 1
            } else {
                common[i + 1][j].max(common[i][j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut out = String::new();
    while i < old.len() || j < new.len() {
        if i < old.len() && j < new.len() && old[i] == new[j] {
            i += 1;
            j += 1;
        } else if j == new.len() || (i < old.len() && common[i + 1][j] >= common[i][j + 1]) {
            out.push_str(&format!("-{:<4} {}\n", i + 1, old[i]));
            i += 1;
        } else {
            out.push_str(&format!("+{:<4} {}\n", j + 1, new[j]));
            j += 1;
        }
    }
    out
}
