//! The variants of one plan. The number of a variant is `block start + mask`,
//! and every block has `1 << optional` places.
//!
//! Up to [`EAGER_OPTIONAL`] `optional(...)` every variant is compiled at
//! startup. Above that, only "all given" and "all None" are (so a refusal still
//! shows at startup), and the others at their first call. At most [`MAX_KEPT`]
//! of those stay; one more is compiled for its call and thrown away.

use std::ops::Deref;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

use crate::driver::{Driver, Fault};
use crate::model::{Catalog, FieldId, ModelId};
use crate::plan::{Cond, Plan};
use crate::ready::Variant;

/// The most `optional(...)` of a plan whose variants are all made at startup.
pub const EAGER_OPTIONAL: usize = 6;
/// The most variants of one plan that are made at first use and kept.
pub const MAX_KEPT: usize = 256;

/// What a variant of one block is compiled from.
pub(crate) struct Recipe {
    pub plan: Plan,
    pub needed: Vec<Vec<FieldId>>,
    pub links: Vec<(ModelId, Cond)>,
    /// The first statement of the plan, when it writes an audited model.
    pub opens: Option<std::sync::Arc<str>>,
    /// [`Driver::locks_while_reading`] of the database.
    pub one_lock: bool,
}

pub struct Variants<D: Driver> {
    slots: Vec<OnceLock<Box<Variant<D>>>>,
    /// One for each block, only when not every variant is made at startup.
    recipes: Vec<Recipe>,
    optional: usize,
    kept: AtomicUsize,
}

/// A variant of a call: one that stays, or one made for this call only.
pub enum Picked<'a, D: Driver> {
    Kept(&'a Variant<D>),
    Once(Box<Variant<D>>),
}

impl<D: Driver> Deref for Picked<'_, D> {
    type Target = Variant<D>;

    fn deref(&self) -> &Variant<D> {
        match self {
            Self::Kept(found) => found,
            Self::Once(made) => made,
        }
    }
}

impl<D: Driver> Variants<D> {
    pub(crate) fn new(optional: usize) -> Self {
        Self { slots: Vec::new(), recipes: Vec::new(), optional, kept: AtomicUsize::new(0) }
    }

    /// The place of the next variant.
    pub(crate) fn next(&self) -> usize {
        self.slots.len()
    }

    pub(crate) fn lazy(&self) -> bool {
        self.optional > EAGER_OPTIONAL
    }

    /// The places of one more block, made at startup where `made` gives one.
    pub(crate) fn block(&mut self, made: Vec<(usize, Variant<D>)>, recipe: Recipe) {
        let start = self.slots.len();
        self.slots.resize_with(start + (1 << self.optional), OnceLock::new);
        for (mask, variant) in made {
            let _ = self.slots[start + mask].set(Box::new(variant));
        }
        if self.lazy() {
            self.recipes.push(recipe);
        }
    }

    /// The variants that exist now.
    pub(crate) fn made(&self) -> impl Iterator<Item = &Variant<D>> {
        self.slots.iter().filter_map(|slot| slot.get().map(|found| &**found))
    }

    pub(crate) fn get(&self, number: usize, cat: &Catalog, name: &str) -> Result<Picked<'_, D>, Fault> {
        let broken = |why: String| Fault::Broken(format!("{name}: {why}"));
        let slot = self.slots.get(number).ok_or_else(|| broken(format!("no variant {number}")))?;
        if let Some(found) = slot.get() {
            return Ok(Picked::Kept(found));
        }
        let recipe = self
            .recipes
            .get(number >> self.optional)
            .ok_or_else(|| broken(format!("variant {number} was not made")))?;
        let mask = (number & ((1 << self.optional) - 1)) as u64;
        let (program, _) =
            crate::compile::compile_linked(cat, &recipe.plan, &recipe.needed, mask, &recipe.links, recipe.opens.as_deref(), recipe.one_lock)
                .map_err(|error| broken(format!("{error:?}")))?;
        let variant = Box::new(Variant::new(program));
        // A call that loses this race may keep one more than the limit.
        if self.kept.load(Ordering::Relaxed) >= MAX_KEPT {
            return Ok(Picked::Once(variant));
        }
        if slot.set(variant).is_ok() {
            self.kept.fetch_add(1, Ordering::Relaxed);
        }
        slot.get().map(|found| Picked::Kept(found)).ok_or_else(|| broken("the variant was lost".into()))
    }
}
