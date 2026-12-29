//! "Copy for my AI agent": one text with the paths, the code, why and the ideas.

use std::fmt::Write;
use std::path::Path;

use v2_studio_format::Problem;

use super::circle;
use super::suggestions::ways;
use crate::project::files::inside;

const AROUND: usize = 4;
const MOST_PLACES: usize = 8;

fn code(root: &Path, file: &str, line: u32, into: &mut String) {
    let Some(path) = inside(root, file) else {
        return;
    };
    let small = std::fs::metadata(&path).is_ok_and(|found| found.len() < 2 << 20);
    let Some(text) = small.then(|| std::fs::read_to_string(&path).ok()).flatten() else {
        return;
    };
    let first = (line as usize).saturating_sub(AROUND + 1);
    // Longer than any run of back ticks a source file is likely to hold.
    let _ = writeln!(into, "\n{file}, line {line}:\n``````");
    for (number, one) in text.lines().enumerate().skip(first).take(2 * AROUND + 1) {
        let _ = writeln!(into, "{:>5}  {one}", number + 1);
    }
    into.push_str("``````\n");
}

pub fn text(root: &Path, problem: &Problem) -> String {
    let mut text = String::from("Fix this problem in my Vector2API app. `vector2 check` found it.\n\n");
    let _ = writeln!(text, "Code: {}\n{}", problem.code, problem.text);
    if let Some(why) = &problem.why {
        let _ = writeln!(text, "Why it is bad: {why}");
    }
    let ideas = ways(problem);
    if !ideas.is_empty() {
        text.push_str("\nIdeas, the best first:\n");
        for (number, idea) in ideas.iter().enumerate() {
            let _ = writeln!(text, "{}. {}", number + 1, idea.text);
        }
    }
    let mut places: Vec<(String, u32)> = problem.at.iter().map(|at| (at.file.clone(), at.line)).collect();
    let steps = circle::parse(&problem.code, &problem.text).map(|circle| circle.steps);
    places.extend(steps.into_iter().flatten().filter_map(|step| step.at));
    places.sort();
    places.dedup();
    for (file, line) in places.iter().take(MOST_PLACES) {
        code(root, file, *line, &mut text);
    }
    text.push_str("\nChange as little as possible, then run `vector2 check` again.\n");
    text
}
