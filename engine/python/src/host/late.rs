//! Objects with `lazy=True`. At the start the engine makes the empty object, so every
//! place that holds it is right from the beginning: a bound method, a contract, an
//! attribute. Before the first call that can reach it, the object is filled: its
//! `__init__`, its attributes, its start hooks. `vector2._late` does the waiting.
//!
//! What a call reaches is worked out once, with the app. A call looks at one flag.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering::Acquire, Ordering::Release};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use pyo3::exceptions::PyRuntimeError;
use pyo3::prelude::*;
use pyo3::types::PyDict;
use v2_config::rules::Finding;
use v2_inject::{From, Request, Step, closure};

use super::make::{Made, Maker, Parts};
use super::reach::Reach;
use super::remote::Part;
use super::steps::Steps;
use super::work::Runnable;
use crate::declare::{Hook, Operation, PyWorld};

/// The pause after a failure: it doubles up to `MOST`.
const FIRST: Duration = Duration::from_secs(1);
const MOST: Duration = Duration::from_secs(30);

/// The lazy steps that one door reaches, in the order in which they are filled.
pub(crate) type Reached = Arc<[usize]>;

/// A route, and what is made for each of its requests.
type Compiled = (Arc<Operation>, Arc<[Maker]>);

/// Which objects of an app wait. Worked out when the app is made.
#[derive(Default)]
pub(crate) struct LatePlan {
    waits: Vec<usize>,
    /// A lazy object that is made at the start all the same, and why.
    notes: Vec<(String, String)>,
}

impl LatePlan {
    pub fn of(
        world: &PyWorld<'_, '_>,
        start: &[Step],
        hooks: &[Hook],
        operations: &[Compiled],
    ) -> Self {
        if world.lazy.is_empty() {
            return Self::default();
        }
        let mut users: HashSet<usize> = hooks.iter().filter(|hook| hook.starts).map(|hook| hook.step).collect();
        for (operation, _) in operations {
            // They run before a call waits for its lazy objects.
            let around = operation.hooks.iter().flat_map(|chain| chain.guards.iter().chain(&chain.arounds));
            let rules = operation.rules.iter().flat_map(|rules| &rules.rules);
            users.extend(around.chain(rules).filter_map(of_start));
        }
        let late = v2_inject::late(start, |one| world.lazy.contains(&one.source), &users);
        let name = |step: usize| &start[step].provider.name;
        let note = |(lazy, by): (usize, usize)| {
            let why = format!(
                "it is made at the start all the same, because {} may use it there: in its __init__, in its \
                 @on_start, or before a call as a guard. Remove lazy=True, or hold it somewhere else.",
                name(by)
            );
            (name(lazy).clone(), why)
        };
        Self { waits: late.waits, notes: late.early.into_iter().map(note).collect() }
    }

    /// A `lazy=True` without effect, for `vector2 check`.
    pub fn findings(&self, flavor: &str) -> impl Iterator<Item = Finding> {
        self.notes.iter().map(move |(name, message)| Finding {
            flavor: flavor.into(),
            rule: "lazy",
            refused: false,
            setting: "lazy=True".into(),
            place: name.clone(),
            message: message.clone(),
        })
    }

    /// Tells every door which lazy objects it reaches.
    pub fn tell(
        &self,
        start: &[Step],
        (operations, places): (&[Compiled], &[usize]),
        reach: &mut [Reach],
        runnables: [&mut [Runnable]; 3],
        part: Option<&mut Part>,
    ) {
        if self.waits.is_empty() {
            return;
        }
        for ((operation, _), reach) in operations.iter().zip(reach) {
            reach.late = self.reached(start, Some(places[operation.unit]), &operation.needs);
        }
        for one in runnables.into_iter().flatten() {
            one.late = self.reached(start, of_start(&one.method.this), &one.method.needs);
        }
        for served in part.into_iter().flat_map(|part| &mut part.served) {
            served.late = self.reached(start, Some(served.step), &Request::default());
        }
    }

    /// What a method of the object at `unit` reaches, with what it asks for itself.
    fn reached(&self, start: &[Step], unit: Option<usize>, needs: &Request) -> Reached {
        let steps = needs.steps.iter().flat_map(|step| step.arguments.iter().chain(&step.attributes));
        let asked = needs.values.iter().chain(steps.map(|(_, from)| from)).filter_map(of_start);
        let all = closure(start, unit.into_iter().chain(asked).collect());
        self.waits.iter().copied().filter(|step| all.contains(step)).collect()
    }
}

fn of_start(from: &From) -> Option<usize> {
    match from {
        From::App(step) => Some(*step as usize),
        _ => None,
    }
}

/// A start hook: its name for messages, its time limit and its method.
type StartHook = (String, f64, String);

#[derive(Default)]
struct Slot {
    filled: AtomicBool,
    state: Mutex<State>,
    hooks: Vec<StartHook>,
}

#[derive(Default)]
struct State {
    /// The task that fills it.
    task: Option<Py<PyAny>>,
    /// After a failure: no new try before this, and the pause of the next one.
    again: Option<Instant>,
    pause: Duration,
    /// What the empty object had, such as the `.flow` of its `@state` methods.
    before: Option<Py<PyDict>>,
}

/// The lazy objects of one running app.
pub(crate) struct LateSet {
    slots: HashMap<usize, Slot>,
    makers: Arc<[Maker]>,
    /// The values of the app, once all are made.
    values: OnceLock<Arc<Made>>,
}

impl LateSet {
    fn new(plan: &LatePlan, makers: Arc<[Maker]>, hooks: &[Hook]) -> Arc<Self> {
        let slot = |step: usize| {
            let own = hooks.iter().filter(|hook| hook.starts && hook.step == step);
            let hooks = own.map(|hook| (hook.name.clone(), hook.timeout, hook.method.clone())).collect();
            (step, Slot { hooks, ..Slot::default() })
        };
        let slots = plan.waits.iter().map(|step| slot(*step)).collect();
        Arc::new(Self { slots, makers, values: OnceLock::new() })
    }

    /// The object of this step is made empty, and filled later.
    pub fn waits(&self, step: usize) -> bool {
        self.slots.contains_key(&step)
    }

    /// The steps of the start, which make these empty.
    pub fn steps(plan: &LatePlan, start: &Arc<[Maker]>, hooks: &[Hook]) -> Steps {
        let mut steps = Steps::of_app(start.clone());
        if !plan.waits.is_empty() {
            steps.late = Some((Self::new(plan, start.clone(), hooks), Reached::default()));
        }
        steps
    }

    pub fn started(&self, values: &Arc<Made>) {
        let _ = self.values.set(values.clone());
    }

    /// Whether one of these is not filled yet. For most calls: no steps, no look.
    pub fn missing(&self, reached: &Reached) -> bool {
        reached.iter().any(|step| !self.slot(*step).filled.load(Acquire))
    }

    /// For `vector2._late.ready`. None: all are there.
    pub fn gate(self: &Arc<Self>, reached: &Reached) -> Option<Gate> {
        self.missing(reached).then(|| Gate { set: self.clone(), steps: reached.clone() })
    }

    /// For a door that keeps it: it is asked at each call.
    pub fn of(self: &Arc<Self>, reached: &Reached) -> Gate {
        Gate { set: self.clone(), steps: reached.clone() }
    }

    /// All of them, for the end of the app.
    pub fn all(self: &Arc<Self>) -> Gate {
        let mut steps: Vec<usize> = self.slots.keys().copied().collect();
        steps.sort_unstable();
        Gate { set: self.clone(), steps: steps.into() }
    }

    fn slot(&self, step: usize) -> &Slot {
        &self.slots[&step]
    }

    fn object<'py>(&self, py: Python<'py>, step: usize) -> PyResult<Bound<'py, PyAny>> {
        let values = self.values.get().ok_or_else(|| PyRuntimeError::new_err("the app has not started"))?;
        Ok(values[step].bind(py).clone())
    }
}

impl Slot {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The lazy objects that one call needs.
#[pyclass(frozen, module = "vector2._engine")]
pub(crate) struct Gate {
    set: Arc<LateSet>,
    steps: Reached,
}

#[pymethods]
impl Gate {
    /// The first object that is not filled yet. After a failure it raises
    /// `Unavailable` until the pause is over.
    fn next(&self, py: Python<'_>) -> PyResult<Option<usize>> {
        let Some(&step) = self.steps.iter().find(|step| !self.set.slot(**step).filled.load(Acquire)) else {
            return Ok(None);
        };
        let again = self.set.slot(step).lock().again;
        let left = again.map(|again| again.saturating_duration_since(Instant::now()));
        let Some(left) = left.filter(|left| !left.is_zero()) else { return Ok(Some(step)) };
        let headers = PyDict::new(py);
        headers.set_item("Retry-After", left.as_secs_f64().ceil().to_string())?;
        let named = PyDict::new(py);
        named.set_item("headers", headers)?;
        let error = py.import("vector2.errors")?.getattr("Unavailable")?;
        // Which part it is stands in the log only.
        Err(PyErr::from_value(error.call(("a part of the app is not ready. Try again in a moment.",), Some(&named))?))
    }

    /// The task that fills the object, when one runs.
    fn task(&self, py: Python<'_>, step: usize) -> Option<Py<PyAny>> {
        self.set.slot(step).lock().task.as_ref().map(|task| task.clone_ref(py))
    }

    fn began(&self, step: usize, task: Py<PyAny>) {
        let old = self.set.slot(step).lock().task.replace(task);
        drop(old);
    }

    /// `__init__` and the attributes. Gives the start hooks: `(name, timeout, call)`.
    fn fill(&self, py: Python<'_>, step: usize) -> PyResult<Vec<(String, f64, Py<PyAny>)>> {
        let object = self.set.object(py, step)?;
        let had = object.getattr_opt("__dict__")?;
        let had = had.and_then(|had| had.cast_into::<PyDict>().ok()).map(|had| had.copy()).transpose()?;
        self.set.slot(step).lock().before = had.map(Bound::unbind);
        let values = self.set.values.get().map_or(&[][..], |values| values.as_slice());
        self.set.makers[step].fill(&object, &Parts { app: values, request: &[], caller: None })?;
        let hooks = self.set.slot(step).hooks.iter();
        hooks.map(|(name, timeout, method)| Ok((name.clone(), *timeout, object.getattr(&**method)?.unbind()))).collect()
    }

    fn filled(&self, step: usize) {
        let slot = self.set.slot(step);
        let old = std::mem::take(&mut *slot.lock());
        slot.filled.store(true, Release);
        drop(old);
    }

    /// Makes the object empty again, for the next try. Gives its name and the pause.
    fn failed(&self, py: Python<'_>, step: usize) -> PyResult<(String, f64)> {
        let slot = self.set.slot(step);
        let (before, pause) = {
            let mut state = slot.lock();
            state.pause = (state.pause * 2).clamp(FIRST, MOST);
            state.again = Some(Instant::now() + state.pause);
            state.task = None;
            (state.before.take(), state.pause)
        };
        let object = self.set.object(py, step)?;
        if let (Some(before), Some(now)) = (before, object.getattr_opt("__dict__")?) {
            now.call_method0("clear")?;
            now.call_method1("update", (before,))?;
        }
        for class in object.get_type().mro() {
            let Some(slots) = class.getattr("__dict__")?.call_method1("get", ("__slots__",))?.extract::<Vec<String>>().ok()
            else {
                continue;
            };
            for name in slots {
                if object.hasattr(&*name)? {
                    object.delattr(&*name)?;
                }
            }
        }
        Ok((self.set.makers[step].name.clone(), pause.as_secs_f64()))
    }

    /// Whether the object of this step was never filled, so it has nothing to stop.
    fn empty(&self, step: usize) -> bool {
        self.set.slots.get(&step).is_some_and(|slot| !slot.filled.load(Acquire))
    }

    /// The tasks that fill an object now, for the end of the app.
    fn tasks(&self, py: Python<'_>) -> Vec<Py<PyAny>> {
        self.steps.iter().filter_map(|step| self.task(py, *step)).collect()
    }
}
