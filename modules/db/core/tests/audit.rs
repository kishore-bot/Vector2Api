//! A plan that writes no audited model is the same program with and without the
//! audit of the app: not one statement, slot or trip more.

mod common;

use std::collections::BTreeSet;

use common::*;
use v2_db::audit;
use v2_db::datum::Datum;
use v2_db::model::{FieldId, ModelId};
use v2_db::plan::{Plan, Step, Value};
use v2_db::program::Program;
use v2_db::ready;
use v2_db::rules::Rules;

fn program(plan: &Plan, audit: Option<&audit::Audit>) -> Program {
    let mut room = ready::MAX_PROGRAMS;
    let fake = Fake::default();
    let found = ready::build(&fake, &catalog(), plan, &Rules::default(), audit, &mut room).expect("built");
    let variant = found.variant(&catalog(), 0).expect("variant");
    variant.program.clone()
}

#[test]
fn only_a_write_of_a_marked_model_gets_the_statement() {
    let marked = ModelId(0);
    let (audit, _) = audit::build(&catalog(), &BTreeSet::from([marked]), &[]).expect("audit");
    let audit = audit.expect("marked");
    let remove = |model| {
        let value = Value::Const(Datum::Int(1));
        let wheres = vec![v2_db::plan::Cond::Compare { field: FieldId(0), sign: v2_db::plan::Sign::Equal, value }];
        quiet("remove", vec![Step::Remove { model, wheres }])
    };
    let other = (0..catalog().models.len())
        .filter_map(|at| u16::try_from(at).ok().map(ModelId))
        .find(|model| {
            let plain = program(&remove(*model), None);
            *model != marked && program(&remove(*model), Some(&audit)) == plain
        });
    assert!(other.is_some(), "a model apart from the marked one is compiled as without audit");
    let (with, plain) = (program(&remove(marked), Some(&audit)), program(&remove(marked), None));
    assert_eq!(with.ops.len(), plain.ops.len() + 1);
    assert_eq!(with.trips.len(), plain.trips.len());
}
