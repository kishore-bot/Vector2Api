//! Point 3: what is only said.

use crate::report;
use crate::ruff::{self, Change};

fn codes(source: &str) -> Vec<(&'static str, bool)> {
    ruff::say(source, false, &|_| false).iter().map(|one| (one.code, one.remove.is_some())).collect()
}

#[test]
fn code_never_reached_is_offered_unless_it_makes_a_generator() {
    assert_eq!(codes("def f():\n    return 1\n    x = 2\n"), [("format.unreachable", true)]);
    assert_eq!(codes("def f():\n    return\n    x = yield 1\n"), [("format.unreachable", false)]);
}

#[test]
fn private_methods_handlers_and_dicts_are_said() {
    let unused = "class A:\n    x = 1\n\n    def _old(self):\n        return 1\n";
    assert_eq!(codes(unused), [("format.unused-method", true)]);
    assert_eq!(codes("@query\ndef f(a) -> None:\n    return None\n"), [("format.untyped", false)]);
    assert_eq!(codes("@listen\ndef f(a: int):\n    return None\n"), [("format.untyped", false)]);
    assert_eq!(codes("@model\nclass A:\n    b: dict[str, int]\n"), [("format.dict", false)]);
}

#[test]
fn an_offer_becomes_an_edit_at_its_line_and_column() {
    let source = "def f():\n    return 1\n    x = 2\n";
    let said = ruff::say(source, false, &|_| false);
    let (start, end) = said.first().and_then(|one| one.remove).expect("an offer");
    let edit = report::edit("a.py", source, &Change { start, end, text: String::new() });
    assert_eq!((edit.line, edit.column, edit.end_line, edit.end_column), (3, 1, 4, 1));
}
