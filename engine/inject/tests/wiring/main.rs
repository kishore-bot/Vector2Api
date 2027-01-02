//! A provider is found by its type and gets what it needs, and every mistake
//! stops the application before it serves.

mod contracts;
mod flavors;
mod lazy;
mod modules;
mod replacing;
mod roles;
mod world;

use v2_inject::{From, Kind, Scope};
use world::{CALLER, app, argument, every, named, want};

#[test]
fn a_marked_class_is_found_without_being_listed() {
    let mut app = app();
    let (clock, _) = app.class("Clock", &[], &[]);
    let one = app.unit("One", &[want("clock", clock)]);
    let two = app.unit("Two", &[want("clock", clock)]);
    // One instance, made before both.
    assert_eq!(
        app.start(&[one, two]),
        ["Clock", "One clock=Clock", "Two clock=Clock"]
    );
}

#[test]
fn a_class_that_two_modules_show_is_one() {
    let mut app = app();
    let policy = app.ty_in("shared", "Policy", &[]);
    let source = app.source("Policy", Kind::Class, policy, &[]);
    app.mark("shared", source);
    app.mark("app", source);
    let unit = app.unit("Refunds", &[want("policy", policy)]);
    assert_eq!(app.start(&[unit]), ["Policy", "Refunds policy=Policy"]);
}

#[test]
fn an_unmarked_class_is_refused_with_both_ways_to_fix_it() {
    let mut app = app();
    let plain = app.ty("Plain", &[]);
    let unit = app.unit("Orders", &[want("store", plain)]);
    assert_eq!(
        app.error(&[unit]),
        "Orders.store needs Plain, but nothing provides it. Mark it with @service, @repo or \
         @provider, or pass provide=[...]."
    );
}

#[test]
fn a_provider_in_a_module_nobody_imports_is_named() {
    let mut app = app();
    let ty = app.ty_in("models", "Pool", &[]);
    let source = app.source("pool", Kind::Function, ty, &[]);
    app.mark("elsewhere", source);
    let unit = app.unit("Orders", &[want("pool", ty)]);
    assert_eq!(
        app.error(&[unit]),
        "Orders.pool needs Pool, but nothing it can see provides it. pool at app:0 does: import \
         it in app, or put it in models, next to Pool."
    );
}

#[test]
fn a_listed_value_wins_over_the_marked_class() {
    let mut app = app();
    let (clock, _) = app.class("Clock", &[], &[]);
    let listed = app.source("listed", Kind::Object, clock, &[]);
    let unit = app.unit("Stamp", &[want("clock", clock)]);
    assert_eq!(
        app.start_with(&[unit], &[listed], &[]),
        ["listed", "Stamp clock=listed"]
    );
}

#[test]
fn a_class_that_is_marked_and_listed_is_one() {
    let mut app = app();
    let (clock, source) = app.class("Clock", &[], &[]);
    let unit = app.unit("Stamp", &[every("clocks", clock)]);
    let start = app.start_with(&[unit], &[source], &[]);
    assert_eq!(
        start,
        ["Clock", "every Clock(Clock)", "Stamp clocks=every Clock"]
    );
}

#[test]
fn a_class_gets_arguments_and_attributes() {
    let mut app = app();
    let (clock, _) = app.class("Clock", &[], &[]);
    let pool = app.ty("Pool", &[]);
    app.function("open_pool", pool, &[want("clock", clock)]);
    let wants = [argument("clock", clock), want("pool", pool)];
    let (report, _) = app.class("Report", &[], &wants);
    let unit = app.unit("Printer", &[want("report", report)]);
    assert_eq!(
        app.start(&[unit]),
        [
            "Clock",
            "open_pool(clock=Clock)", // a function has only arguments
            "Report(clock=Clock) pool=open_pool",
            "Printer report=Report",
        ]
    );
}

#[test]
fn nothing_asks_for_a_unit() {
    let mut app = app();
    let stock = app.ty("Stock", &[]);
    let stock_unit = app.source("Stock", Kind::Unit, stock, &[]);
    let orders = app.unit("Orders", &[want("stock", stock)]);
    assert!(
        app.error(&[orders, stock_unit])
            .starts_with("Orders.stock needs Stock, but Stock is a unit.")
    );
}

#[test]
fn names_choose_between_providers_of_one_type() {
    let mut app = app();
    let pool = app.ty("Pool", &[]);
    app.function("main_pool", pool, &[]);
    let reports = app.function("reports_pool", pool, &[]);
    app.label(reports, "reports");
    let wants = [named("reports", pool, "reports"), want("main", pool)];
    let unit = app.unit("Reports", &wants);
    assert_eq!(
        app.start(&[unit]),
        [
            "reports_pool",
            "main_pool",
            "Reports reports=reports_pool main=main_pool"
        ]
    );
    let unit = app.unit("Wrong", &[named("pool", pool, "missing")]);
    assert_eq!(
        app.error(&[unit]),
        "Wrong.pool needs Pool named 'missing', but nothing provides it with that name. Names of \
         Pool: reports."
    );
}

#[test]
fn only_named_providers_ask_for_a_name() {
    let mut app = app();
    let pool = app.ty("Pool", &[]);
    let reports = app.function("reports_pool", pool, &[]);
    app.label(reports, "reports");
    let unit = app.unit("Orders", &[want("pool", pool)]);
    assert_eq!(
        app.error(&[unit]),
        "Orders.pool needs Pool, but nothing provides an unnamed Pool. Names here: reports. Ask \
         with Annotated[Pool, Named(...)]."
    );
}

#[test]
fn two_unnamed_providers_are_an_error_that_suggests_names() {
    let mut app = app();
    let base = app.ty("Base", &[]);
    app.class("A", &[base], &[]);
    app.class("B", &[base], &[]);
    let unit = app.unit("Mixed", &[want("one", base)]);
    assert_eq!(
        app.error(&[unit]),
        "Mixed.one needs Base, but there is more than one: A at app:0, B at app:1. Give them \
         names with @provider(name=...), and ask with Annotated[Base, Named(...)]."
    );
}

#[test]
fn a_protocol_fits_only_who_says_so() {
    let mut app = app();
    let outbox = app.protocol("Outbox");
    let extends = app.ty("Mail", &[outbox]);
    let silent = app.source("Mail", Kind::Class, extends, &[]);
    app.mark("app", silent);
    let unit = app.unit("Newsletter", &[want("outbox", outbox)]);
    assert!(app.error(&[unit]).starts_with(
        "Newsletter.outbox needs Outbox, but no provider says it gives Outbox. Add gives=Outbox"
    ));
    let smtp = app.source("Smtp", Kind::Class, outbox, &[]);
    app.mark("app", smtp);
    assert_eq!(app.start(&[unit]), ["Smtp", "Newsletter outbox=Smtp"]);
}

#[test]
fn a_list_gets_every_provider_in_order() {
    let mut app = app();
    let check = app.ty("Check", &[]);
    app.class("DbCheck", &[check], &[]);
    let (_, cache) = app.class("CacheCheck", &[check], &[]);
    app.label(cache, "cache"); // a name does not matter for a list
    let unit = app.unit("Health", &[every("checks", check)]);
    assert_eq!(
        app.start(&[unit]),
        [
            "DbCheck",
            "CacheCheck",
            "every Check(DbCheck, CacheCheck)",
            "Health checks=every Check",
        ]
    );
}

#[test]
fn an_empty_list_needs_a_default() {
    let mut app = app();
    let dial = app.ty("Dial", &[]);
    let unit = app.unit("Dials", &[every("dials", dial)]);
    assert_eq!(
        app.error(&[unit]),
        "Dials.dials needs every Dial, but nothing provides it. Mark a class or function with \
         @provider, or pass provide=[...]. To allow none, give the parameter a default, such as \
         = []"
    );
    let mut optional = every("dials", dial);
    optional.optional = true;
    let unit = app.unit("Optional", &[optional]);
    assert_eq!(app.start(&[unit]), ["Optional"]);
}

#[test]
fn a_request_value_cannot_reach_an_app_value() {
    let mut app = app();
    let (turn, source) = app.class("Turn", &[], &[]);
    app.per_request(source);
    let ledger = app.unit("Ledger", &[want("turn", turn)]);
    let message = "needs Turn, which exists only during one request, but";
    assert_eq!(
        app.error(&[ledger]),
        format!(
            "Ledger.turn {message} Ledger is shared by all requests. Take it as a handler \
             parameter instead."
        )
    );
    let board = app.unit("Board", &[every("turns", turn)]);
    assert_eq!(
        app.error(&[board]),
        "Board.turns needs every Turn: Turn at app:0 exists only during one request, but Board \
         is shared by all requests."
    );
    let (holder, _) = app.class("Holder", &[], &[argument("turn", turn)]);
    let keeper = app.unit("Keeper", &[want("holder", holder)]);
    assert!(
        app.error(&[keeper])
            .contains(&format!("Holder.turn {message} Holder is shared"))
    );
    let caller = app.unit("Who", &[want("caller", CALLER)]);
    assert!(
        app.error(&[caller])
            .contains("needs Caller, which exists only during one request")
    );
}

#[test]
fn circles_show_the_path() {
    let mut app = app();
    let (a, b) = (app.ty("A", &[]), app.ty("B", &[]));
    let first = app.source("A", Kind::Class, a, &[want("b", b)]);
    let second = app.source("B", Kind::Class, b, &[want("a", a)]);
    app.mark("app", first);
    app.mark("app", second);
    let start = app.unit("Start", &[want("a", a)]);
    assert_eq!(
        app.error(&[start]),
        "these need each other in a circle: A -> B -> A. Move the shared part into a third one."
    );
    let part = app.ty("Part", &[]);
    app.class("Whole", &[part], &[every("parts", part)]);
    let unit = app.unit("Uses", &[every("parts", part)]);
    assert!(app.error(&[unit]).contains("circle: Whole -> Whole."));
}

#[test]
fn wrong_lists_are_refused() {
    let mut app = app();
    let store = app.ty("Store", &[]);
    let (one, two) = (
        app.source("Store", Kind::Object, store, &[]),
        app.source("make_store", Kind::Object, store, &[]),
    );
    let unit = app.unit("Orders", &[]);
    assert_eq!(
        app.error_with(&[unit], &[one, two], &[]),
        "Store is provided more than once: by Store and make_store. Keep one, or give one of them \
         its own name with @provider(name=...)."
    );
    app.label(two, "second");
    assert_eq!(
        app.start_with(&[unit], &[one, two], &[]),
        ["Store", "make_store", "Orders"]
    );
    assert_eq!(
        app.error(&[one]),
        "Store is not a unit. Add @unit above the class."
    );
    assert_eq!(
        app.error(&[unit, unit]),
        "a unit is listed more than once: Orders"
    );
    assert_eq!(
        app.error_with(&[], &[unit], &[]),
        "Orders is a unit. List it as App(Orders, ...)."
    );
}

#[test]
fn settings_are_read_when_nothing_else_provides_them() {
    let mut app = app();
    let ty = app.ty("ShopSettings", &[]);
    let source = app.source("ShopSettings", Kind::Settings, ty, &[]);
    app.section(ty, source);
    let one = app.unit("One", &[want("settings", ty)]);
    let two = app.unit("Two", &[want("settings", ty)]);
    let shared = [
        "ShopSettings",
        "One settings=ShopSettings",
        "Two settings=ShopSettings",
    ];
    assert_eq!(app.start(&[one, two]), shared);
    let own = app.source("own", Kind::Object, ty, &[]);
    assert_eq!(
        app.start_with(&[one], &[own], &[]),
        ["own", "One settings=own"]
    );

    let bad = app.ty("BadSettings", &[]);
    let unit = app.unit("Shop", &[want("settings", bad)]);
    assert_eq!(
        app.error(&[unit]),
        "vector.toml [bad]: page: is required\nShop.settings needs BadSettings"
    );
}

#[test]
fn a_type_that_cannot_be_compared_says_why() {
    let mut app = app();
    app.class("Clock", &[], &[]);
    let odd = app.ty("Odd", &[]);
    let unit = app.unit("Orders", &[want("odd", odd)]);
    assert_eq!(
        app.error(&[unit]),
        "Orders.odd needs Odd, but it cannot be compared with the providers (it is odd). Use a \
         normal base class."
    );
}

#[test]
fn a_provider_that_nobody_uses_is_not_asked_what_it_needs() {
    let mut app = app();
    let nothing = app.ty("Nothing", &[]);
    app.class("Broken", &[], &[want("x", nothing)]);
    let (clock, _) = app.class("Clock", &[], &[]);
    let unit = app.unit("Stamp", &[want("clock", clock)]);
    assert_eq!(app.start(&[unit]), ["Clock", "Stamp clock=Clock"]);
    assert!(!app.asked.contains(&"Broken".into()));
    // Each module is read once.
    assert_eq!(app.asked.iter().filter(|name| *name == "app").count(), 1);
}

#[test]
fn a_ready_unit_of_the_framework_uses_what_the_app_marks() {
    let mut app = app();
    let store = app.ty_in("vector2.ai", "Store", &[]);
    app.function("my_store", store, &[]);
    let ready = app.unit("Usage", &[want("store", store)]);
    app.set(ready, |unit| unit.module = "vector2.ai".into());
    let own = app.unit("Shop", &[]);
    assert_eq!(
        app.start(&[ready, own]),
        ["my_store", "Usage store=my_store", "Shop"]
    );
}

#[test]
fn a_handler_gets_only_its_own_steps() {
    let mut app = app();
    let (pool, _) = app.class("Pool", &[], &[]);
    let (session, source) = app.class("Session", &[], &[argument("pool", pool)]);
    app.per_request(source);
    let audit = app.ty("Audit", &[]);
    let source = app.function(
        "audit",
        audit,
        &[want("who", CALLER), want("session", session)],
    );
    app.set(source, |provider| {
        provider.scope = Scope::Request;
        provider.waits = true;
    });
    let unit = app.unit("Shop", &[want("pool", pool)]);

    let (steps, request) = app.handler(&[unit], &[want("pool", pool)]);
    assert!(steps.is_empty() && !request.waits);
    assert_eq!(request.values, [From::App(0)]);

    let (steps, request) = app.handler(&[unit], &[want("session", session)]);
    assert_eq!(steps, ["Session(pool=Pool)"]);
    assert!(!request.waits);

    // A session that two things ask for is made once.
    let wants = [
        want("audit", audit),
        want("session", session),
        want("me", CALLER),
    ];
    let (steps, request) = app.handler(&[unit], &wants);
    let expected = [
        "Session(pool=Pool)",
        "audit(who=Caller, session=own Session)",
    ];
    assert_eq!(steps, expected);
    assert!(request.waits);
    assert_eq!(
        request.values,
        [From::Request(1), From::Request(0), From::Caller]
    );
}

#[test]
fn a_provider_that_only_a_handler_asks_for_starts_too() {
    let mut app = app();
    let (deep, _) = app.class("Deep", &[], &[]);
    let (pool, _) = app.class("Pool", &[], &[want("deep", deep)]);
    let unit = app.unit("Shop", &[]);
    let mut graph = app.graph(&[unit], &[], &[]).unwrap();
    let node = graph
        .ask(&want("pool", pool), "Shop.get(pool)", "app", None)
        .unwrap();
    let plan = graph.finish().unwrap();
    let names: Vec<_> = plan.start.iter().map(|step| &*step.provider.name).collect();
    assert_eq!(names, ["Shop", "Deep", "Pool"]);
    assert_eq!(plan.request(&[node]).values, [From::App(2)]);
    assert_eq!(plan.used_by(2), ["Shop.get(pool)"]);
    assert_eq!(plan.used_by(1), ["Pool.deep"]);
}

#[test]
fn an_optional_list_of_a_handler_is_empty() {
    let mut app = app();
    let dial = app.ty("Dial", &[]);
    let unit = app.unit("Shop", &[]);
    let mut wanted = every("dials", dial);
    wanted.optional = true;
    let (steps, request) = app.handler(&[unit], &[wanted]);
    assert_eq!(steps, ["every Dial"]);
    assert_eq!(request.values, [From::Request(0)]);
}
