//! Follows a route that only hands its parameters on, layer by layer, to its
//! `@db` method. The server asks the objects, `explain` asks its graph. Every
//! step that is not certain ends with a reason, and Python answers.

use pyo3::prelude::*;
use pyo3::types::PyTuple;

use crate::bridge::forms::{Input, Place};

/// The most layers between a route and its `@db` method.
const LIMIT: usize = 8;

/// A step, or in plain words why Python has to run.
pub(super) type Step<T> = PyResult<Result<T, String>>;

pub(super) trait Owners<'py> {
    type Owner;
    /// What stands in `self.<attribute>` of the owner.
    fn part(&mut self, owner: &Self::Owner, attribute: &str) -> Step<Self::Owner>;
    /// The function that `owner.<name>(...)` runs, and whose method it is.
    fn method(&mut self, owner: Self::Owner, name: &str) -> Step<(Self::Owner, Bound<'py, PyAny>)>;
    /// Whether the function is a `@db` method itself.
    fn database(&self, function: &Bound<'py, PyAny>) -> PyResult<bool>;
}

/// Where a route ends.
pub(super) struct End<'py> {
    /// The `@db` method.
    pub function: Bound<'py, PyAny>,
    /// For each of its parameters, the place of the route's parameter. None:
    /// the route is the `@db` method.
    pub order: Option<Vec<Handed>>,
}

/// The place of a parameter of the route, and whether only the `user_id` of the
/// `Caller` there is handed on.
pub(super) type Handed = (usize, bool);

/// Why Python still runs a route that does hand on to a `@db` method.
pub(super) struct Behind {
    /// The `@db` method writes, or uses a model of a tenant.
    pub writes: bool,
    pub tenant: bool,
    /// The route is a query, or public.
    pub reads: bool,
    pub public: bool,
    /// A layer goes through a contract.
    pub contract: bool,
}

impl Behind {
    /// Asked by the server and by `explain` for a route with layers.
    pub(super) fn python(&self) -> Option<&'static str> {
        Some(if self.writes && self.reads {
            "it is a query, but its @db function writes"
        } else if self.writes && self.contract {
            // Python runs a contract's query in a scope that refuses every write.
            "it writes behind a query of a contract, which only reads"
        } else if self.tenant && self.public {
            "a public route has no tenant, and the model belongs to one"
        } else {
            return None;
        })
    }
}

/// The inputs of the route in the order of the `@db` method. None: Python. A
/// `Caller` goes only as its `user_id`, and only a `Caller` has one to give.
pub(super) fn arranged(inputs: Vec<Input>, order: Option<Vec<Handed>>) -> Option<Vec<Input>> {
    let caller = |input: &Input| matches!(input.place, Place::Caller);
    let Some(order) = order else {
        return (!inputs.iter().any(caller)).then_some(inputs);
    };
    if order.len() != inputs.len() {
        return None;
    }
    let mut held: Vec<Option<Input>> = inputs.into_iter().map(Some).collect();
    let take = |(place, user): Handed| {
        held.get_mut(place)?.take().filter(|input| caller(input) == user)
    };
    order.into_iter().map(take).collect()
}

pub(super) fn follow<'py, O: Owners<'py>>(
    owners: &mut O,
    mut owner: O::Owner,
    mut function: Bound<'py, PyAny>,
) -> Step<End<'py>> {
    let forward = function.py().import("vector2._forward")?;
    let mut order: Option<Vec<Handed>> = None;
    for layers in 0..=LIMIT {
        if owners.database(&function)? {
            return Ok(Ok(End { function, order }));
        }
        if layers == LIMIT {
            break;
        }
        let layer = forward.call_method1("layer", (&function,))?;
        let Ok(layer) = layer.cast_into::<PyTuple>() else {
            return Ok(Err(text(forward.call_method1("layer", (&function,))?)?));
        };
        let attribute: String = layer.get_item(0)?.extract()?;
        let name: String = layer.get_item(1)?.extract()?;
        let part = match owners.part(&owner, &attribute)? {
            Ok(part) => part,
            Err(why) => return Ok(Err(why)),
        };
        let (next, inner) = match owners.method(part, &name)? {
            Ok(found) => found,
            Err(why) => return Ok(Err(why)),
        };
        let arguments = (&function, &inner, layer.get_item(2)?, layer.get_item(3)?);
        let passed = forward.call_method1("passes", arguments)?;
        let Ok(passed) = passed.cast::<PyTuple>() else {
            return Ok(Err(text(passed)?));
        };
        let passed: Vec<Handed> = passed.extract()?;
        order = Some(match order {
            None => passed,
            Some(order) => passed
                .into_iter()
                .map(|(place, user)| (order[place].0, order[place].1 || user))
                .collect(),
        });
        (owner, function) = (next, inner);
    }
    Ok(Err(format!("more than {LIMIT} layers lie before the database")))
}

/// The text that `vector2._forward` gave instead of a result.
pub(super) fn text(why: Bound<'_, PyAny>) -> PyResult<String> {
    why.extract()
}
