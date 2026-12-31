//! A route or unit that moves into a file that already exists, or whose file is
//! split or merged, keeps its protections or is reported.

use super::rules;

const HEAD: &str = "from vector2 import unit, query\n";
const ROUTE: &str = "@query(allow=\"orders.read\", rate=Rate(10))\n\
async def mine(user, tenant: str) -> list:\n    return await repo.of(tenant)\n";
const UNIT: &str = "@unit(guards=(Owner,))\nclass Orders:\n    async def all(self):\n        return 1\n";
const OTHER: &str = "def helper():\n    return 1\n";

const A: &str = "features/orders/unit.py";
const B: &str = "features/orders/web.py";
const C: &str = "features/orders/more.py";

fn text(parts: &[&str]) -> String {
    parts.concat()
}

/// `mine` leaves A, which keeps `stays`, and arrives in B.
fn moved(stays: Option<&str>, arrives: &str) -> Vec<&'static str> {
    let before = text(&[HEAD, ROUTE]);
    let before = stays.map_or(before.clone(), |_| text(&[&before, OTHER]));
    let after = stays.map(|stays| text(&[HEAD, stays]));
    let old = text(&[HEAD, "x = 1\n"]);
    let new = text(&[&old, arrives]);
    rules(&[(A, Some(&before), after.as_deref()), (B, Some(&old), Some(&new))])
}

#[test]
fn a_clean_move_into_an_existing_file_says_nothing() {
    for stays in [None, Some(OTHER)] {
        assert_eq!(moved(stays, ROUTE), Vec::<&str>::new());
    }
}

#[test]
fn every_protection_lost_on_the_way_is_reported() {
    for stays in [None, Some(OTHER)] {
        let lost = |from: &str, to: &str| moved(stays, &ROUTE.replace(from, to));
        assert_eq!(lost("allow=\"orders.read\", ", ""), ["auth.allow_removed"]);
        assert_eq!(lost("\"orders.read\"", "\"orders.all\""), ["auth.allow_changed"]);
        assert_eq!(lost("Rate(10)", "Rate(1000)"), ["limit.raised"]);
        assert_eq!(lost("rate=Rate(10)", "public=True, rate=Rate(10)"), ["auth.public"]);
        let tenant = ROUTE.replace(", tenant: str", "").replace("of(tenant)", "of()");
        assert_eq!(moved(stays, &tenant), ["tenant.dropped"]);
    }
}

#[test]
fn a_guard_lost_on_the_way_into_an_existing_file_is_reported() {
    let new = text(&[HEAD, &UNIT.replace("(guards=(Owner,))", "")]);
    let found = rules(&[
        (A, Some(&text(&[HEAD, UNIT])), None),
        (B, Some(HEAD), Some(&new)),
    ]);
    assert_eq!(found, ["auth.guard_removed"]);
}

#[test]
fn a_split_and_a_merge_lose_nothing_silently() {
    let both = text(&[HEAD, ROUTE, UNIT]);
    let open = text(&[HEAD, &ROUTE.replace("allow=\"orders.read\", ", "")]);
    let bare = text(&[HEAD, &UNIT.replace("(guards=(Owner,))", "")]);
    // Split into two new files.
    let split = rules(&[(A, Some(&both), None), (B, None, Some(&open)), (C, None, Some(&bare))]);
    assert_eq!(split, ["auth.allow_removed", "auth.guard_removed"]);
    // Two files merged into a third.
    let merged = text(&[&open, &UNIT.replace("(guards=(Owner,))", "")]);
    let merge = rules(&[
        (A, Some(&text(&[HEAD, ROUTE])), None),
        (B, Some(&text(&[HEAD, UNIT])), None),
        (C, None, Some(&merged)),
    ]);
    assert_eq!(merge, ["auth.allow_removed", "auth.guard_removed"]);
}

#[test]
fn a_twin_without_a_permission_does_not_cover_the_one_that_had_it() {
    let plain = text(&[HEAD, "async def mine():\n    return 1\n"]);
    let open = text(&[HEAD, "x = 1\n", &ROUTE.replace("allow=\"orders.read\", ", "")]);
    let found = rules(&[
        (A, Some(&plain), None),
        (B, Some(&text(&[HEAD, ROUTE])), Some(HEAD)),
        (C, Some(&text(&[HEAD, "x = 1\n"])), Some(&open)),
    ]);
    assert_eq!(found, ["auth.allow_removed"]);
}

#[test]
fn a_move_over_a_function_of_the_same_name_is_still_compared() {
    let weak = text(&[HEAD, "def mine():\n    return 1\n"]);
    let new = text(&[HEAD, &ROUTE.replace("allow=\"orders.read\", ", "")]);
    let found = rules(&[(A, Some(&text(&[HEAD, ROUTE])), None), (B, Some(&weak), Some(&new))]);
    assert_eq!(found, ["auth.allow_removed"]);
}

#[test]
fn a_feature_named_tests_is_not_a_test_folder() {
    let route = text(&[HEAD, ROUTE]);
    let open = route.replace("allow=\"orders.read\", ", "");
    let code = |path| rules(&[(path, Some(route.as_str()), Some(open.as_str()))]);
    for app in ["features/tests/unit.py", "services/shop/features/tests/deep/unit.py"] {
        assert_eq!(code(app), ["auth.allow_removed"], "{app}");
    }
    let tests = [
        "features/orders/tests/unit.py",
        "tests/features/orders.py",
        "features/tests/test_unit.py",
        "features/tests/tests/unit.py",
    ];
    for test in tests {
        assert_eq!(code(test), Vec::<&str>::new(), "{test}");
    }
}

#[test]
fn a_namesake_from_another_file_does_not_cover_a_rename() {
    let route = text(&[HEAD, ROUTE]);
    let renamed = text(&[HEAD, &ROUTE.replace("allow=\"orders.read\", ", "").replace("def mine", "def other")]);
    let namesake = "async def other(tenant: str):\n    return tenant\n";
    let found = rules(&[(A, Some(namesake), None), (B, Some(&route), Some(&renamed))]);
    assert!(found.contains(&"auth.allow_removed"), "{found:?}");
    let unit = text(&[HEAD, UNIT]);
    let bare = text(&[HEAD, &UNIT.replace("(guards=(Owner,))", "").replace("class Orders", "class Sales")]);
    let namesake = "class Sales:\n    tenant: str\n";
    let found = rules(&[(A, Some(namesake), None), (B, Some(&unit), Some(&bare))]);
    assert!(found.contains(&"auth.guard_removed"), "{found:?}");
}
