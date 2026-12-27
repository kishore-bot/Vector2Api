//! The report of one run, as text.

use std::fmt::Write;
use std::path::Path;

use crate::samples::{Function, Samples};

/// The rows of each table.
const BY_OWN: usize = 40;
const BY_TOTAL: usize = 25;

/// What the report does not have. Said in it, so no one reads more into it.
pub(crate) const NOT_THERE: &str = "Rust frames: not there (the engine gives its sampler out through no service)\n\
                                    By route:    not there (the samples carry no route)\n";

/// A name of the app as one line without control characters.
fn clean(text: &str) -> String {
    text.chars().filter(|sign| !sign.is_control()).take(300).collect()
}

fn percent(part: u64, total: u64) -> f64 {
    part as f64 * 100.0 / total.max(1) as f64
}

fn table(text: &mut String, title: &str, functions: &[&Function], total: u64, app: &Path) {
    let _ = writeln!(
        text,
        "\n{title}\n{:>6} {:>8} {:>6} {:>8}  function (file:line)",
        "self%", "self", "with%", "with"
    );
    for one in functions {
        let file = Path::new(&one.file);
        let file = file.strip_prefix(app).unwrap_or(file).display().to_string();
        let _ = writeln!(
            text,
            "{:>6.1} {:>8} {:>6.1} {:>8}  {} ({}:{})",
            percent(one.own, total),
            one.own,
            percent(one.total, total),
            one.total,
            clean(&one.name),
            clean(&file),
            one.line
        );
    }
}

/// `app`: the folder of the app; files under it are shown from there.
pub(crate) fn text(samples: &Samples, pid: u32, seconds: u32, rate: u32, app: &Path) -> String {
    let mut text = format!(
        "CPU time of the Python code of process {pid}: {seconds} s at {rate} Hz, {} samples\n{NOT_THERE}",
        samples.total
    );
    if samples.total == 0 {
        text.push_str("\nNo sample: the process used no CPU time in Python while it was watched. Send it requests during the run.\n");
        return text;
    }
    let mut own: Vec<&Function> = samples.functions.iter().filter(|one| one.own > 0).collect();
    own.sort_by(|a, b| {
        b.own
            .cmp(&a.own)
            .then_with(|| (&a.file, a.line).cmp(&(&b.file, b.line)))
    });
    own.truncate(BY_OWN);
    table(&mut text, "In the function itself:", &own, samples.total, app);
    let mut with: Vec<&Function> = samples.functions.iter().collect();
    with.sort_by(|a, b| {
        b.total
            .cmp(&a.total)
            .then_with(|| (&a.file, a.line).cmp(&(&b.file, b.line)))
    });
    with.truncate(BY_TOTAL);
    table(&mut text, "With what it calls:", &with, samples.total, app);
    if samples.dropped > 0 {
        let _ = writeln!(text, "\n{} records over the limit were dropped.", samples.dropped);
    }
    text
}
