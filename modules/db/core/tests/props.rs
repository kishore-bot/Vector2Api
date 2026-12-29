//! Property-style tests: over a grid of plans and over seeded random plans, every
//! statement on a tenant model carries the tenant rule, and no input panics.
//! Written only; the tests run after all coding is done.

mod common;

use common::*;
use v2_db::datum::Datum;
use v2_db::model::{Catalog, FieldId, ModelId};
use v2_db::op::{Filter, Op, Owned};
use v2_db::plan::{Answer, Cond, Order, Plan, Refusal, Sign, Step, StepId, Sum, Test, Value};

fn tenant_of(cat: &Catalog, model: ModelId) -> Option<FieldId> {
    cat.models.get(usize::from(model.0)).and_then(|owner| owner.tenant)
}

/// A filter on a tenant model holds the tenant condition at its top level, and
/// every bulk condition inside it does the same for its own model.
fn guarded(cat: &Catalog, model: ModelId, filter: &Filter) -> bool {
    let Some(tenant) = tenant_of(cat, model) else {
        return true;
    };
    let top = match filter {
        Filter::All(parts) => parts.iter().any(|part| {
            matches!(part, Filter::Compare { field, sign: Sign::Equal, .. } if *field == tenant)
        }),
        _ => false,
    };
    top && nested_guarded(cat, filter)
}

fn nested_guarded(cat: &Catalog, filter: &Filter) -> bool {
    match filter {
        Filter::InRows { model, filter, .. } => guarded(cat, *model, filter) && nested_guarded(cat, filter),
        Filter::All(items) | Filter::Any(items) => items.iter().all(|item| nested_guarded(cat, item)),
        Filter::Not(inner) => nested_guarded(cat, inner),
        _ => true,
    }
}

fn owned_guarded(cat: &Catalog, owned: &[Owned]) -> bool {
    owned.iter().all(|rule| guarded(cat, rule.model, &rule.filter))
}

fn op_guarded(cat: &Catalog, op: &Op) -> bool {
    match op {
        Op::Select { model, filter, .. }
        | Op::Lock { model, filter }
        | Op::Counts { model, filter, .. }
        | Op::Group { model, filter, .. }
        | Op::Page { model, filter, .. }
        | Op::UpdateMany { model, filter, .. }
        | Op::Delete { model, filter } => guarded(cat, *model, filter),
        Op::Update { model, filter, owned, .. } => guarded(cat, *model, filter) && owned_guarded(cat, owned),
        Op::Insert { model, values, owned, .. } => {
            let tenant_written = match tenant_of(cat, *model) {
                None => true,
                Some(tenant) => values.iter().any(|(field, _)| *field == tenant),
            };
            tenant_written && owned_guarded(cat, owned)
        }
        Op::InsertMany { model, values, owned, .. } => {
            let tenant_written = match tenant_of(cat, *model) {
                None => true,
                Some(tenant) => values.iter().any(|(field, _)| *field == tenant),
            };
            tenant_written && owned_guarded(cat, owned)
        }
        Op::Take { model, filter, .. } => guarded(cat, *model, filter),
        // Never made from a plan.
        Op::Fixed { .. } => false,
        Op::Upsert { model, values, guard, owned, .. } => {
            let tenant_written = match tenant_of(cat, *model) {
                None => true,
                Some(tenant) => values.iter().any(|(field, _)| *field == tenant),
            };
            tenant_written && guarded(cat, *model, guard) && owned_guarded(cat, owned)
        }
    }
}

/// The operations of a plan, when it passes the checks and compiles.
fn try_compile(plan: &Plan) -> Option<Vec<Op>> {
    let cat = catalog();
    v2_db::check_plan::check(&cat, plan).ok()?;
    let needed = v2_db::needed::fields(plan);
    let (program, _) = v2_db::compile::compile(&cat, plan, &needed, 0).ok()?;
    Some(program.ops)
}

#[test]
fn every_statement_on_a_tenant_model_is_guarded_on_a_grid_of_plans() {
    let cat = catalog();
    let mut compiled = 0_usize;
    for model in 0..3_u16 {
        let plain = Vec::new();
        let with_title = vec![Cond::Compare {
            field: FieldId(2),
            sign: Sign::Equal,
            value: arg(1),
        }];
        for wheres in [plain, with_title] {
            let steps = vec![
                Step::Get { wheres: Vec::new(),
                    model: ModelId(model),
                    key: arg(0),
                    lock: true,
                },
                Step::Find {
                    model: ModelId(model),
                    wheres: wheres.clone(),
                    order: vec![Order {
                        field: FieldId(0),
                        down: false,
                    }],
                    limit: None,
                    lock: true,
                },
                Step::Count {
                    model: ModelId(model),
                    wheres: wheres.clone(),
                },
                Step::Remove {
                    model: ModelId(model),
                    wheres: wheres.clone(),
                },
                Step::Change {
                    model: ModelId(model),
                    wheres: wheres.clone(),
                    set: vec![(FieldId(2), arg(1))],
                },
                Step::Save { wheres: Vec::new(),
                    model: ModelId(model),
                    key: arg(0),
                    set: vec![(FieldId(2), arg(1))],
                    version: Some(arg(2)),
                },
                Step::Save { wheres: Vec::new(),
                    model: ModelId(model),
                    key: arg(0),
                    set: Vec::new(),
                    version: None,
                },
                Step::Group {
                    model: ModelId(model),
                    wheres: wheres.clone(),
                    by: vec![FieldId(2)],
                    sums: vec![(Sum::Count, None)],
                    order: Vec::new(),
                    limit: None,
                },
                Step::Page {
                    model: ModelId(model),
                    wheres: wheres.clone(),
                    order: vec![Order {
                        field: FieldId(0),
                        down: false,
                    }],
                    size: Value::Const(Datum::Int(5)),
                    cursor: arg(3),
                },
                Step::Add {
                    model: ModelId(model),
                    values: vec![(FieldId(2), arg(1))],
                    each: None,
                },
            ];
            for step in steps {
                let plan = quiet("grid", vec![step]);
                if let Some(ops) = try_compile(&plan) {
                    compiled += 1;
                    for op in &ops {
                        assert!(op_guarded(&cat, op), "unguarded statement: {op:?}");
                    }
                }
            }
        }
    }
    assert!(compiled > 10, "the grid should compile in many places, got {compiled}");
}

/// A small seeded generator. The same seed gives the same plans every run.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }

    fn pick(&mut self, below: u64) -> u64 {
        self.next() % below.max(1)
    }

    fn index(&mut self, below: usize) -> u16 {
        u16::try_from(self.pick(below as u64)).unwrap_or(0)
    }
}

fn random_sign(rng: &mut Lcg) -> Sign {
    match rng.pick(6) {
        0 => Sign::Equal,
        1 => Sign::NotEqual,
        2 => Sign::Less,
        3 => Sign::LessEqual,
        4 => Sign::Greater,
        _ => Sign::GreaterEqual,
    }
}

fn random_value(rng: &mut Lcg, steps_before: usize) -> Value {
    match rng.pick(6) {
        0 => arg(rng.index(3)),
        1 => Value::Const(Datum::Int(rng.pick(10) as i64)),
        2 => Value::Now,
        3 if steps_before > 0 => Value::Row {
            step: StepId(rng.index(steps_before)),
            field: FieldId(rng.index(3)),
        },
        4 => Value::Const(Datum::Null),
        _ => Value::Item { path: Vec::new() },
    }
}

fn random_cond(rng: &mut Lcg, steps_before: usize, depth: usize) -> Cond {
    let choice = if depth > 1 { rng.pick(3) } else { rng.pick(6) };
    match choice {
        0 => Cond::Compare {
            field: FieldId(rng.index(8)),
            sign: random_sign(rng),
            value: random_value(rng, steps_before),
        },
        1 => Cond::Contains {
            field: FieldId(rng.index(8)),
            value: random_value(rng, steps_before),
            fold: false,
        },
        2 => Cond::Not(Box::new(Cond::Compare {
            field: FieldId(rng.index(8)),
            sign: random_sign(rng),
            value: random_value(rng, steps_before),
        })),
        3 => Cond::All(vec![random_cond(rng, steps_before, depth + 1)]),
        4 => Cond::Given {
            value: arg(rng.index(2)),
            part: Box::new(Cond::Compare {
                field: FieldId(rng.index(8)),
                sign: Sign::Equal,
                value: arg(0),
            }),
        },
        _ => Cond::Any(vec![random_cond(rng, steps_before, depth + 1)]),
    }
}

fn random_wheres(rng: &mut Lcg, steps_before: usize) -> Vec<Cond> {
    let count = rng.pick(3) as usize;
    (0..count).map(|_| random_cond(rng, steps_before, 0)).collect()
}

fn random_step(rng: &mut Lcg, index: usize) -> Step {
    let model = ModelId(rng.index(3));
    match rng.pick(10) {
        0 => Step::Get { wheres: Vec::new(),
            model,
            key: random_value(rng, index),
            lock: rng.pick(2) == 1,
        },
        1 => Step::Find {
            model,
            wheres: random_wheres(rng, index),
            order: Vec::new(),
            limit: if rng.pick(2) == 1 { Some(arg(0)) } else { None },
            lock: rng.pick(2) == 1,
        },
        2 => Step::Count {
            model,
            wheres: random_wheres(rng, index),
        },
        3 => Step::Add {
            model,
            values: vec![(FieldId(rng.index(4)), random_value(rng, index))],
            each: if rng.pick(4) == 0 { Some(arg(0)) } else { None },
        },
        4 => Step::Change {
            model,
            wheres: random_wheres(rng, index),
            set: vec![(FieldId(rng.index(4)), random_value(rng, index))],
        },
        5 => Step::Remove {
            model,
            wheres: random_wheres(rng, index),
        },
        6 => Step::Save { wheres: Vec::new(),
            model,
            key: random_value(rng, index),
            set: vec![(FieldId(rng.index(4)), random_value(rng, index))],
            version: if rng.pick(2) == 1 { Some(arg(2)) } else { None },
        },
        7 => Step::Check {
            test: Test::Compare {
                left: random_value(rng, index),
                sign: random_sign(rng),
                right: random_value(rng, index),
            },
            error: Refusal {
                code: "bad".into(),
                message: "not allowed".into(),
            },
        },
        8 => Step::Group {
            model,
            wheres: random_wheres(rng, index),
            by: vec![FieldId(rng.index(3))],
            sums: vec![(Sum::Count, None)],
            order: Vec::new(),
            limit: None,
        },
        _ => Step::Page {
            model,
            wheres: random_wheres(rng, index),
            order: vec![Order {
                field: FieldId(rng.index(3)),
                down: false,
            }],
            size: Value::Const(Datum::Int(1 + rng.pick(9) as i64)),
            cursor: arg(3),
        },
    }
}

#[test]
fn random_plans_never_panic_and_the_compiled_ones_are_guarded() {
    let cat = catalog();
    let mut rng = Lcg(42);
    let mut compiled = 0_usize;
    for _ in 0..2_000 {
        let count = 1 + rng.pick(4) as usize;
        let steps: Vec<Step> = (0..count).map(|index| random_step(&mut rng, index)).collect();
        let answer = if rng.pick(2) == 0 {
            Answer::Nothing
        } else {
            Answer::Value(random_value(&mut rng, count))
        };
        let plan = plan("random", steps, answer);
        if let Some(ops) = try_compile(&plan) {
            compiled += 1;
            for op in &ops {
                assert!(op_guarded(&cat, op), "unguarded statement in {plan:?}: {op:?}");
            }
        }
    }
    assert!(compiled > 0, "some random plans should compile");
}

#[test]
fn random_plans_that_compile_also_open_without_a_panic() {
    let mut rng = Lcg(7);
    for _ in 0..300 {
        let count = 1 + rng.pick(3) as usize;
        let steps: Vec<Step> = (0..count).map(|index| random_step(&mut rng, index)).collect();
        let candidate = quiet("random", steps);
        let _ = open(Fake::default(), &[candidate]);
    }
}
