//! The names and steps of a circle, read from the text that `vector2 check`
//! writes: `title: a -> b -> a. what (file:line); what`. A text of another
//! shape gives nothing, and the problem is shown without a drawing.

#[derive(Debug, PartialEq, Eq)]
pub struct Step {
    pub from: String,
    pub to: String,
    pub what: String,
    pub at: Option<(String, u32)>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Circle {
    pub title: String,
    /// The last step closes the circle: it is the one to cut.
    pub steps: Vec<Step>,
}

/// More than this is not drawn.
const MOST: usize = 40;

fn step(from: &str, to: &str, line: &str) -> Step {
    let placed = line.strip_suffix(')').and_then(|line| line.rsplit_once(" ("));
    let placed = placed.and_then(|(what, place)| {
        let (file, number) = place.rsplit_once(':')?;
        Some((what, (file.to_owned(), number.parse().ok()?)))
    });
    let (what, at) = placed.map_or((line, None), |(what, at)| (what, Some(at)));
    Step {
        from: from.to_owned(),
        to: to.to_owned(),
        what: what.to_owned(),
        at,
    }
}

pub fn parse(code: &str, text: &str) -> Option<Circle> {
    if !code.starts_with("circle.") {
        return None;
    }
    let text = text.split(". Python said: ").next()?;
    let (title, rest) = text.split_once(": ")?;
    let (path, lines) = rest.split_once(". ")?;
    let names: Vec<&str> = path.split(" -> ").collect();
    let lines: Vec<&str> = lines.split("; ").collect();
    let count = names.len().checked_sub(1)?;
    if count == 0 || count > MOST || lines.len() != count || names[0] != names[count] {
        return None;
    }
    let steps = lines.iter().enumerate();
    Some(Circle {
        title: title.to_owned(),
        steps: steps.map(|(at, line)| step(names[at], names[at + 1], line)).collect(),
    })
}

impl Circle {
    /// `orders -> payments -> orders`
    pub fn path(&self) -> String {
        let mut names: Vec<&str> = self.steps.iter().map(|step| &*step.from).collect();
        names.extend(self.steps.first().map(|step| &*step.from));
        names.join(" -> ")
    }
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn the_path_and_the_places() {
        let text = "these files import each other in a circle: f.a -> f.b -> f.a. \
                    f.a imports f.b (f/a.py:3); f.b imports f.a. Python said: cannot (x)";
        let found = parse("circle.imports", text).expect("circle");
        assert_eq!(found.path(), "f.a -> f.b -> f.a");
        assert_eq!(found.steps[0].at, Some(("f/a.py".to_owned(), 3)));
        assert_eq!(found.steps[1].at, None);
        assert_eq!(parse("border.import", text), None);
        assert_eq!(parse("circle.imports", "a circle: a -> b. x"), None);
    }
}
