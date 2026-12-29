//! A circle as SVG: the nodes on a ring, one arrow for each step, the step to
//! cut in another color and with words. Colors come from the classes of the
//! page. The same path stands as text beside it, so this is hidden from screen
//! readers.

use std::f64::consts::TAU;

use super::html::Html;
use crate::features::circle::Circle;

const NODE_HEIGHT: f64 = 28.0;
const LETTER: f64 = 8.0;
const LONGEST: usize = 26;
/// Keeps the two arrows of a circle of two apart.
const APART: f64 = 9.0;

#[derive(Clone, Copy)]
struct Point(f64, f64);

impl Point {
    fn add(self, other: Point, times: f64) -> Point {
        Point(self.0 + other.0 * times, self.1 + other.1 * times)
    }
    fn text(self) -> String {
        format!("{:.0},{:.0}", self.0, self.1)
    }
}

fn label(name: &str) -> String {
    match name.chars().count() > LONGEST {
        true => name.chars().take(LONGEST - 1).chain(['…']).collect(),
        false => name.to_owned(),
    }
}

fn width(name: &str) -> f64 {
    name.chars().count().min(LONGEST) as f64 * LETTER + 16.0
}

/// Where the line from the middle of a box in direction `toward` leaves it.
fn border(middle: Point, toward: Point, wide: f64) -> Point {
    let x = (wide / 2.0) / toward.0.abs().max(1e-6);
    let y = (NODE_HEIGHT / 2.0) / toward.1.abs().max(1e-6);
    middle.add(toward, x.min(y))
}

fn number(html: &mut Html, name: &'static str, value: f64) {
    html.attr(name, &format!("{value:.0}"));
}

/// The group of one arrow. A click opens its line, when it has one.
fn open(html: &mut Html, key: &str, step: usize, placed: bool, cut: bool) {
    html.raw("<g");
    html.attr("class", if cut { "edge cut" } else { "edge" });
    if placed {
        html.attr("data-act", "step")
            .attr("data-id", key)
            .attr("data-step", &step.to_string());
    }
    html.raw(">");
}

/// `tip` is where the arrow ends and `along` the way it goes.
fn head(html: &mut Html, tip: Point, along: Point) {
    let back = tip.add(along, -10.0);
    let side = Point(-along.1, along.0);
    let points = [tip, back.add(side, 5.0), back.add(side, -5.0)].map(Point::text);
    html.raw("<polygon").attr("points", &points.join(" ")).raw("/>");
}

pub fn svg(circle: &Circle, key: &str) -> Html {
    let count = circle.steps.len();
    let names: Vec<&str> = circle.steps.iter().map(|step| &*step.from).collect();
    let widest = names.iter().map(|name| width(name)).fold(0.0, f64::max);
    let ring = match count {
        1 => 0.0,
        _ => (count as f64 * 34.0).max(widest * 0.8).max(100.0),
    };
    let half = Point(ring + widest / 2.0 + 50.0, ring + 80.0);
    let middle = |at: usize| {
        // Two stand side by side, more start at the top.
        let turn = if count == 2 { 0.5 } else { -0.25 };
        let angle = TAU * (turn + at as f64 / count as f64);
        Point(half.0 + ring * angle.cos(), half.1 + ring * angle.sin())
    };
    let mut html = Html::new();
    html.raw("<svg xmlns=\"http://www.w3.org/2000/svg\" class=\"circle\" aria-hidden=\"true\"");
    html.attr("viewBox", &format!("0 0 {:.0} {:.0}", 2.0 * half.0, 2.0 * half.1));
    number(&mut html, "width", 2.0 * half.0);
    html.raw(">");
    for (at, step) in circle.steps.iter().enumerate() {
        let cut = at + 1 == count;
        open(&mut html, key, at, step.at.is_some(), cut);
        html.raw("<title>").text(&step.what).raw("</title>");
        let (from, to) = (middle(at), middle((at + 1) % count));
        let word = if count == 1 {
            // A loop above the one node.
            let start = from.add(Point(-20.0, -NODE_HEIGHT / 2.0), 1.0);
            let end = from.add(Point(20.0, -NODE_HEIGHT / 2.0), 1.0);
            let path = format!(
                "M {} C {} {} {}",
                start.text(),
                start.add(Point(-30.0, -50.0), 1.0).text(),
                end.add(Point(30.0, -50.0), 1.0).text(),
                end.text()
            );
            html.raw("<path").attr("d", &path).raw("/>");
            head(&mut html, end, Point(-0.5, 0.86));
            from.add(Point(0.0, -62.0), 1.0)
        } else {
            let (x, y) = (to.0 - from.0, to.1 - from.1);
            let length = x.hypot(y).max(1.0);
            let along = Point(x / length, y / length);
            let side = Point(-along.1, along.0);
            let shift = if count == 2 { APART } else { 0.0 };
            let start = border(from, along, width(names[at])).add(side, shift);
            let back = Point(-along.0, -along.1);
            let end = border(to, back, width(names[(at + 1) % count])).add(side, shift);
            html.raw("<path")
                .attr("d", &format!("M {} L {}", start.text(), end.text()))
                .raw("/>");
            head(&mut html, end, along);
            let mid = Point((start.0 + end.0) / 2.0, (start.1 + end.1) / 2.0);
            mid.add(side, 14.0)
        };
        if cut {
            html.raw("<text class=\"word\"");
            number(&mut html, "x", word.0);
            number(&mut html, "y", word.1);
            html.raw(">cut here</text>");
        }
        html.raw("</g>");
    }
    for (at, name) in names.iter().enumerate() {
        let (spot, wide) = (middle(at), width(name));
        html.raw("<g class=\"node\"");
        if circle.steps[at].at.is_some() {
            html.attr("data-act", "step")
                .attr("data-id", key)
                .attr("data-step", &at.to_string());
        }
        html.raw("><title>").text(name).raw("</title><rect rx=\"4\"");
        number(&mut html, "x", spot.0 - wide / 2.0);
        number(&mut html, "y", spot.1 - NODE_HEIGHT / 2.0);
        number(&mut html, "width", wide);
        number(&mut html, "height", NODE_HEIGHT);
        html.raw("/><text");
        number(&mut html, "x", spot.0);
        number(&mut html, "y", spot.1);
        html.raw(">").text(&label(name)).raw("</text></g>");
    }
    html.raw("</svg>");
    html
}

#[cfg(test)]
mod tests {
    use super::svg;
    use crate::features::circle::{Circle, Step};

    #[test]
    fn names_of_the_app_are_text_in_the_drawing() {
        let step = |from: &str, to: &str| Step {
            from: from.into(),
            to: to.into(),
            what: "<script>".into(),
            at: Some(("a.py".into(), 1)),
        };
        for steps in [
            vec![step("<img>", "<img>")],
            vec![step("<img>", "b\"onload=\""), step("b\"onload=\"", "<img>")],
        ] {
            let circle = Circle {
                title: String::new(),
                steps,
            };
            let text = svg(&circle, "0f").finish();
            assert!(!text.contains("<img") && !text.contains("<script"), "{text}");
            assert!(!text.contains("\"onload") && !text.contains("style="), "{text}");
            assert!(text.contains("edge cut"));
        }
    }
}
