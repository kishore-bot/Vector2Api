//! Puts the rules of `only` into a plan: the one place that does it. Every step
//! and condition is named here without a wildcard, so a new kind of step does not
//! compile until somebody has decided what a rule does with it.

use crate::model::{Catalog, Model, ModelId, OnDelete};
use crate::plan::{CallerPart, Cond, Plan, Step, Value};
use crate::rules::Rules;

/// A plan with the rules in it.
#[derive(Debug)]
pub struct Restricted {
    pub plan: Plan,
    /// The conditions on the rows that a written link may point to. The compiler
    /// adds them to the owner check of the link.
    pub links: Vec<(ModelId, Cond)>,
    /// Which rules the plan uses; 0 means that no rule changes it.
    pub applied: u64,
}

struct Scope<'a> {
    cat: &'a Catalog,
    rules: &'a Rules,
    mask: u64,
    /// The caller is missing: every comparison with it must give no rows.
    nobody: bool,
    links: Vec<(ModelId, Cond)>,
    applied: u64,
}

/// `plan` with the rules of `mask` on every row that it reads or changes. With
/// `nobody`, the form for a call that lacks a value of the caller.
///
/// # Errors
/// The plan does something that cannot carry a rule. The text says what to change.
pub fn restrict(cat: &Catalog, plan: &Plan, rules: &Rules, mask: u64, nobody: bool) -> Result<Restricted, String> {
    let mut scope = Scope { cat, rules, mask, nobody, links: Vec::new(), applied: 0 };
    let mut out = plan.clone();
    for step in &mut out.steps {
        scope.step(step)?;
    }
    Ok(Restricted { plan: out, links: scope.links, applied: scope.applied })
}

impl Scope<'_> {
    fn model(&self, id: ModelId) -> Result<&Model, String> {
        self.cat.models.get(usize::from(id.0)).ok_or_else(|| format!("model {} does not exist", id.0))
    }

    /// Whether a rule of the mask is on this model.
    fn ruled(&self, model: ModelId) -> bool {
        self.rules.picked(self.mask).any(|rule| rule.model == model)
    }

    /// The conditions of the rules on `model`: each must hold.
    fn of(&mut self, model: ModelId) -> Vec<Cond> {
        let mut out = Vec::new();
        for (place, rule) in self.rules.list.iter().enumerate() {
            if self.mask & (1 << place) == 0 || rule.model != model {
                continue;
            }
            self.applied |= 1 << place;
            // The conditions of a rule are not ruled themselves: two rules that
            // name each other would never end.
            out.push(if self.nobody { without_caller(&rule.cond, false) } else { rule.cond.clone() });
        }
        out
    }

    /// The conditions of a step on `model`, and of the rows inside them.
    fn wheres(&mut self, model: ModelId, wheres: &mut Vec<Cond>) {
        for cond in wheres.iter_mut() {
            self.cond(cond);
        }
        let rules = self.of(model);
        wheres.extend(rules);
    }

    fn cond(&mut self, cond: &mut Cond) {
        match cond {
            Cond::InRows { model, wheres, .. } => self.wheres(*model, wheres),
            Cond::All(items) | Cond::Any(items) => items.iter_mut().for_each(|item| self.cond(item)),
            Cond::Not(inner) => self.cond(inner),
            Cond::Given { part, .. } => self.cond(part),
            Cond::Compare { .. }
            | Cond::In { .. }
            | Cond::Contains { .. }
            | Cond::StartsWith { .. }
            | Cond::Search { .. } => {}
        }
    }

    /// A written link may only point to a row that the caller sees.
    fn links(&mut self, model: ModelId, written: &[(crate::model::FieldId, Value)]) -> Result<(), String> {
        for (field, _) in written {
            let found = self.model(model)?.fields.get(usize::from(field.0));
            let Some(reference) = found.and_then(|field| field.refers) else {
                continue;
            };
            let target = reference.model;
            if self.links.iter().any(|(known, _)| *known == target) {
                continue;
            }
            for cond in self.of(target) {
                self.links.push((target, cond));
            }
        }
        Ok(())
    }

    /// A delete changes the rows that link to the deleted ones, by itself in the
    /// database: no rule can be put there.
    fn deletes(&mut self, model: ModelId) -> Result<(), String> {
        if self.model(model)?.deleted.is_some() {
            return Ok(());
        }
        let mut seen = vec![model];
        let mut next = 0;
        while let Some(current) = seen.get(next).copied() {
            next += 1;
            for (place, other) in self.cat.models.iter().enumerate() {
                let child = ModelId(u16::try_from(place).map_err(|_| "too many models")?);
                for field in &other.fields {
                    let Some(reference) = field.refers.filter(|reference| reference.model == current) else {
                        continue;
                    };
                    if reference.on_delete == OnDelete::Restrict {
                        continue;
                    }
                    if self.ruled(child) {
                        self.of(child);
                        return Err(format!(
                            "it removes rows of {}, which also changes rows of {} (on_delete of {}), and {} has a rule with only, which a delete cannot follow. Use on_delete restrict and remove those rows in a step of their own, or give {} a SoftDelete field",
                            self.model(model)?.name, other.name, field.name, other.name, self.model(model)?.name
                        ));
                    }
                    if reference.on_delete == OnDelete::Cascade && !seen.contains(&child) {
                        seen.push(child);
                    }
                }
            }
        }
        Ok(())
    }

    fn step(&mut self, step: &mut Step) -> Result<(), String> {
        match step {
            Step::Get { model, wheres, .. }
            | Step::Find { model, wheres, .. }
            | Step::Count { model, wheres }
            | Step::Group { model, wheres, .. }
            | Step::Page { model, wheres, .. } => self.wheres(*model, wheres),
            Step::Add { model, values, .. } => self.links(*model, values)?,
            Step::Change { model, wheres, set } => {
                self.wheres(*model, wheres);
                self.links(*model, set)?;
            }
            Step::Save { model, wheres, set, .. } => {
                self.wheres(*model, wheres);
                self.links(*model, set)?;
            }
            Step::Take { model, wheres, set, .. } | Step::SetMany { model, wheres, set, .. } => {
                self.wheres(*model, wheres);
                self.links(*model, set)?;
            }
            Step::Remove { model, wheres } => {
                self.wheres(*model, wheres);
                self.deletes(*model)?;
            }
            Step::Put { model, values, set, .. } => {
                if self.ruled(*model) {
                    self.of(*model);
                    return Err(format!(
                        "put on {} cannot follow its rule with only: it may change a row that the caller cannot see",
                        self.model(*model)?.name
                    ));
                }
                self.links(*model, values)?;
                self.links(*model, set)?;
            }
            // It compares values that earlier steps gave, and each of them is ruled.
            Step::Check { .. } => {}
        }
        Ok(())
    }
}

/// The rule for a call without the caller. A comparison with the caller gives no
/// row: it is false, or true under an odd number of `not`, so the whole rule can
/// only let through less. `In(field, NULL)` would not do that under `not`.
fn without_caller(cond: &Cond, odd: bool) -> Cond {
    let nothing = || if odd { Cond::All(Vec::new()) } else { Cond::Any(Vec::new()) };
    let caller = |value: &Value| matches!(value, Value::Caller(CallerPart::User | CallerPart::Tenant | CallerPart::Permissions));
    match cond {
        Cond::Compare { value, .. }
        | Cond::Contains { value, .. }
        | Cond::StartsWith { value, .. }
        | Cond::Search { value, .. } => if caller(value) { nothing() } else { cond.clone() },
        Cond::In { values, .. } => if caller(values) { nothing() } else { cond.clone() },
        // Rows of another model that the caller picks count as one comparison.
        Cond::InRows { .. } => if crate::rules::reads(cond) != 0 { nothing() } else { cond.clone() },
        Cond::All(items) => Cond::All(items.iter().map(|item| without_caller(item, odd)).collect()),
        Cond::Any(items) => Cond::Any(items.iter().map(|item| without_caller(item, odd)).collect()),
        Cond::Not(inner) => Cond::Not(Box::new(without_caller(inner, !odd))),
        Cond::Given { .. } => nothing(),
    }
}
