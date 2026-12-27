//! What the builder makes, and that `v2-db` reads the same out of its cells.
//! Written only; the tests run after all coding is done.

use v2_db_use::sdk::Val;
use v2_db_use::{
    Arg, Col, Fun, Function, Schema, Sign, Table, Tenant, add, cells, check, clock, clock_plus, count, counted, find,
    given, item, none, page, put, take, was_new,
};

const ITEMS: &str = "v2_items";
const ID: Col = Col::int("id");
const OWNER: Col = Col::text("owner");
const NAME: Col = Col::text("name");
const HITS: Col = Col::int("hits");
const SEEN: Col = Col::time("seen").nullable();

const RUN: Fun = Fun("run");
const WHO: Arg = Arg::of("name", NAME);
const SOME: Arg = Arg::of("names", NAME).list().optional();
const MANY: Arg = Arg::int("many");

fn items() -> Table {
    Table::new(ITEMS, Tenant::Column(OWNER)).key(ID).column(NAME).column_or(HITS, 0).column(SEEN).unique(&[NAME])
}

fn refused(tables: &[Table], function: Function) -> String {
    match Schema::new("kit", tables, &[function]) {
        Ok(_) => panic!("it was accepted"),
        Err(error) => error.message().to_owned(),
    }
}

/// Every step and value of the builder comes back from the decoder as it was.
#[test]
fn the_decoder_reads_what_the_encoder_writes() {
    let function = Function::new(RUN, &[WHO, SOME, MANY])
        .then(put(ITEMS, &[NAME]).named("put").set(NAME.set(WHO)).update(HITS.set(HITS.plus(1))).update(SEEN.set(clock())))
        .then(take(ITEMS, MANY).when(given(SOME, NAME.among(SOME))).by(HITS.desc()).set(SEEN.set(clock_plus(60))))
        .then(find(ITEMS).when(NAME.starts_with(WHO)).when(SEEN.ne(none())).by(ID.asc()).limit(5).lock())
        .then(count(ITEMS).named("count").when(NAME.contains(WHO)))
        .then(check(counted("count"), Sign::Greater, 0, "E_NOT_FOUND", "nothing there"))
        .then(add(ITEMS).set(NAME.set(WHO)))
        .then(page(ITEMS, 10, none()).by(ID.asc()))
        .gives(&[ID, NAME]);
    let other = Function::new(Fun("new"), &[WHO])
        .then(put(ITEMS, &[NAME]).named("put").set(NAME.set(WHO)))
        .gives_value(was_new("put"));
    let schema = Schema::new("kit", &[items()], &[function, other]).expect("right");
    let plans: Vec<Val> = schema.plans.iter().map(|plan| cells::plan(plan).expect("cells")).collect();
    let (catalog, read) =
        v2_db::decode::load(&cells::catalog(&schema.catalog), &Val::List(plans)).expect("read");
    assert_eq!(format!("{catalog:?}"), format!("{:?}", schema.catalog));
    assert_eq!(format!("{read:?}"), format!("{:?}", schema.plans));
}

#[test]
fn a_table_without_tenant_says_none() {
    let free = Table::new("v2_free", Tenant::NoTenant).key(ID);
    let schema = Schema::new("kit", &[free], &[]).expect("right");
    assert!(v2_db::decode::tenant_said(&cells::catalog(&schema.catalog)).is_ok());
}

#[test]
fn mistakes_are_named_at_open() {
    let one = || Function::new(RUN, &[WHO]);
    let other = Col::text("nothing");
    assert!(refused(&[items()], one().then(find(ITEMS).when(other.eq(WHO)))).contains("no column nothing"));
    assert!(refused(&[items()], one().then(find("v2_no"))).contains("v2_no"));
    assert!(refused(&[items()], one().then(find(ITEMS).set(NAME.set(WHO)))).contains("no .set"));
    assert!(refused(&[items()], one().then(find(ITEMS).when(NAME.eq(MANY)))).contains("many is not in the list"));
    // A value of another kind is refused with the table and the column.
    let number = |step| Function::new(RUN, &[MANY]).then(step);
    assert!(refused(&[items()], number(find(ITEMS).when(NAME.eq(MANY)))).contains("v2_items.name is text"));
    assert!(refused(&[items()], number(add(ITEMS).set(NAME.set(MANY)))).contains("v2_items.name"));
    assert!(refused(&[items()], number(find(ITEMS).when(NAME.among(MANY)))).contains("list argument"));
    assert!(refused(&[items()], one().then(find(ITEMS).limit(WHO))).contains("whole number"));
    let listed = Function::new(RUN, &[SOME]).then(find(ITEMS).when(NAME.eq(SOME)));
    assert!(refused(&[items()], listed).contains("not a list"));
    assert!(refused(&[items()], one().then(put(ITEMS, &[HITS]).set(NAME.set(WHO)))).contains("run"));
    assert!(refused(&[Table::new("jobs", Tenant::NoTenant).key(ID)], one()).contains("v2_"));
    assert!(refused(&[Table::new("v2_x", Tenant::NoTenant).column(ID)], one()).contains(".key"));
    assert!(Schema::new("", &[items()], &[]).is_err());
}

const PAIR: &[Col] = &[NAME, SEEN];
const PAIRS: Arg = Arg::rows("pairs", PAIR);

/// `each` with its places reads back as it was written.
#[test]
fn rows_of_an_add_come_back_with_their_places() {
    let step = add(ITEMS).each(PAIRS).set(NAME.set(item(0))).set(SEEN.set(item(1)));
    let function = Function::new(RUN, &[PAIRS]).then(step).gives(&[ID]);
    let schema = Schema::new("kit", &[items()], &[function]).expect("right");
    let plans: Vec<Val> = schema.plans.iter().map(|plan| cells::plan(plan).expect("cells")).collect();
    let (_, read) = v2_db::decode::load(&cells::catalog(&schema.catalog), &Val::List(plans)).expect("read");
    assert_eq!(format!("{read:?}"), format!("{:?}", schema.plans));
}

#[test]
fn mistakes_with_rows_are_named_at_open() {
    let many = || Function::new(RUN, &[PAIRS]);
    let each = || add(ITEMS).each(PAIRS);
    assert!(refused(&[items()], many().then(add(ITEMS).set(NAME.set(item(0))))).contains("only in add"));
    assert!(refused(&[items()], many().then(each().set(NAME.set(item(2))))).contains("no item(2)"));
    assert!(refused(&[items()], many().then(each().set(NAME.set(item(1))))).contains("v2_items.name"));
    assert!(refused(&[items()], many().then(each().set(NAME.set(item(0))).set(SEEN.set(clock())))).contains("clock"));
    assert!(refused(&[items()], many().then(find(ITEMS).when(NAME.among(PAIRS)))).contains("holds rows"));
    assert!(refused(&[items()], many().then(find(ITEMS).each(PAIRS))).contains("no .each"));
    let one = Function::new(RUN, &[WHO]).then(add(ITEMS).each(WHO).set(NAME.set(WHO)));
    assert!(refused(&[items()], one).contains("Arg::rows"));
}
