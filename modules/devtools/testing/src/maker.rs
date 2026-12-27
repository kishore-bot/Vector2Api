//! The input of the cases of one route: a value that fits every declared type,
//! and in each later case one place of it replaced by a strange value. So one
//! bad field never hides the others. A case is a function of the seed, the
//! route and the number only, so it can be made again.

use serde_json::Value;

use crate::values::{self, Edge, Rng};

/// Places of one route that get strange values.
const MAX_PLACES: usize = 200;
const MAX_DEPTH: usize = 24;
/// The most bytes of one input.
const MAX_INPUT: usize = 1 << 20;

/// One step from the input object down to a place in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    Key(String),
    Item(usize),
    /// A member of `anyOf`.
    Choice(usize),
}

/// The cases of one route.
pub struct Plan {
    schema: Value,
    places: Vec<(Vec<Step>, Edge)>,
    seed: u64,
}

/// FNV-1a, so each route has values of its own on every computer.
fn hashed(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3))
}

impl Plan {
    /// `route` is `METHOD path`; `schema` is the input schema of the route.
    #[must_use]
    pub fn new(schema: Value, seed: u64, route: &str) -> Self {
        let mut spots = Vec::new();
        walk(&schema, &mut Vec::new(), &mut spots);
        // Every place gets one kind of value before any gets the next.
        let mut places = Vec::new();
        for edge in values::EDGES {
            for (path, node) in &spots {
                if values::applies(node, edge, path) {
                    places.push((path.clone(), edge));
                }
            }
        }
        Self { schema, places, seed: seed ^ hashed(route) }
    }

    /// Case 0 has every field, case 1 only the required ones. Then one place at
    /// a time, and after all of them one place at random with random values.
    /// None: this value cannot be made or is larger than 1 MiB.
    #[must_use]
    pub fn case(&self, number: usize) -> Option<(String, Vec<u8>)> {
        let mut rng = Rng::new(self.seed.wrapping_add((number as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)));
        let place = match number {
            0 | 1 => None,
            _ if self.places.is_empty() => None,
            _ => match self.places.get(number - 2) {
                Some(place) => Some(place),
                None => self.places.get(rng.below(self.places.len() as u64) as usize),
            },
        };
        let full = number != 1;
        let target = place.map(|(path, edge)| (path.as_slice(), *edge));
        let value = build(&self.schema, target, full, 0, &mut rng)?;
        let input = serde_json::to_vec(&value).ok().filter(|input| input.len() <= MAX_INPUT)?;
        let kind = match place {
            Some((path, edge)) => format!("{} at {}", edge.name(), written(path)),
            None if full => "every field".to_owned(),
            None => "required fields only".to_owned(),
        };
        Some((kind, input))
    }
}

/// `order.items[0].name`.
fn written(path: &[Step]) -> String {
    let mut text = String::new();
    for step in path {
        match step {
            Step::Key(name) => {
                if !text.is_empty() {
                    text.push('.');
                }
                text.push_str(name);
            }
            Step::Item(at) => text.push_str(&format!("[{at}]")),
            Step::Choice(_) => {}
        }
    }
    text
}

/// Every place below `schema`, with the schema of the place.
fn walk<'s>(schema: &'s Value, path: &mut Vec<Step>, spots: &mut Vec<(Vec<Step>, &'s Value)>) {
    if path.len() >= MAX_DEPTH {
        return;
    }
    let mut below: Vec<(Step, &Value, bool)> = Vec::new();
    if let Some(choices) = schema["anyOf"].as_array() {
        // The members are other forms of this place, not places of their own.
        // A member takes the strange values of its own type, such as the text of
        // an optional field.
        for (at, choice) in choices.iter().enumerate() {
            below.push((Step::Choice(at), choice, choice["type"] != "null"));
        }
    } else if let Some(fields) = schema["properties"].as_object() {
        below.extend(fields.iter().map(|(name, field)| (Step::Key(name.clone()), field, true)));
    } else if let Some(prefix) = schema["prefixItems"].as_array() {
        below.extend(prefix.iter().enumerate().map(|(at, item)| (Step::Item(at), item, true)));
    } else if schema["items"].is_object() && schema["maxItems"].as_u64() != Some(0) {
        below.push((Step::Item(0), &schema["items"], true));
    }
    for (step, node, place) in below {
        if spots.len() >= MAX_PLACES {
            return;
        }
        path.push(step);
        if place {
            spots.push((path.clone(), node));
        }
        walk(node, path, spots);
        path.pop();
    }
}

type Target<'a> = Option<(&'a [Step], Edge)>;

/// The rest of the target below `step`, if it goes that way.
fn below<'a>(target: Target<'a>, step: &Step) -> Target<'a> {
    let (path, edge) = target?;
    let (first, rest) = path.split_first()?;
    (first == step).then_some((rest, edge))
}

pub(crate) fn build(schema: &Value, target: Target<'_>, full: bool, depth: usize, rng: &mut Rng) -> Option<Value> {
    if depth > MAX_DEPTH {
        return None;
    }
    if let Some(([], edge)) = target {
        return values::edge(schema, edge, rng);
    }
    if let Some(choices) = schema["anyOf"].as_array() {
        let wanted = target.and_then(|(path, _)| match path.first() {
            Some(Step::Choice(at)) => Some(*at),
            _ => None,
        });
        let at = wanted.or_else(|| choices.iter().position(|one| one["type"] != "null")).unwrap_or(0);
        return build(choices.get(at)?, below(target, &Step::Choice(at)), full, depth + 1, rng);
    }
    if let Some(fields) = schema["properties"].as_object() {
        let required = schema["required"].as_array();
        let mut made = serde_json::Map::new();
        for (name, field) in fields {
            let step = Step::Key(name.clone());
            let next = below(target, &step);
            let needed = required.is_some_and(|list| list.iter().any(|one| one == name.as_str()));
            if matches!(next, Some(([], Edge::Omit))) || (next.is_none() && !full && !needed) {
                continue;
            }
            made.insert(name.clone(), build(field, next, full, depth + 1, rng)?);
        }
        return Some(Value::Object(made));
    }
    if schema["type"] == "array" {
        let prefix = schema["prefixItems"].as_array();
        let count = match prefix {
            Some(prefix) => prefix.len(),
            None => values::item_count(schema, target.and_then(|(path, _)| path.first()))?,
        };
        let mut made = Vec::with_capacity(count);
        for at in 0..count {
            let item = prefix.and_then(|prefix| prefix.get(at)).unwrap_or(&schema["items"]);
            made.push(build(item, below(target, &Step::Item(at)), full, depth + 1, rng)?);
        }
        return Some(Value::Array(made));
    }
    values::valid(schema, rng)
}
