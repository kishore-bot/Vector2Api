//! Point 5: never another meaning, no comment lost, a second run changes nothing.

use std::collections::BTreeSet;

use super::{alone, formatted, stays};
use crate::ruff;

const UNIT: &str = "features/shop/unit.py";

#[test]
fn the_comparison_refuses_another_tree() {
    let none = BTreeSet::new();
    assert!(!ruff::same_after_cleaning("x = 1\n", "x = 2\n", &none));
    assert!(!ruff::same_after_cleaning("import a\nx = 1\n", "x = 1\n", &none));
    // Moved across a statement.
    assert!(!ruff::same_after_cleaning("import a\nx = 1\nimport b\n", "import a\nimport b\nx = 1\n", &none));
    assert!(!ruff::same_after_layout("x = (1, 2)\n", "x = 1, 3\n"));
}

#[test]
fn a_second_run_changes_nothing() {
    let once = alone("import sys\nimport os\nfrom vector2 import unit\ndef f( a ):\n    return f'{os.sep}',sys,unit,a\n");
    assert!(once.starts_with("import os\nimport sys\n\nfrom vector2 import unit\n"));
    assert_eq!(alone(&once), once);
}

#[test]
fn imports_are_not_sorted_when_order_may_matter() {
    let effect = "import zz_patch\nimport os\n\nos.sep\n";
    stays(UNIT, effect, &[]);
    let done = formatted(UNIT, effect, &[]).map(|done| done.unsorted().is_some());
    assert_eq!(done, Ok(true));
    stays(UNIT, "from b import x\nfrom a import x\n\nx\n", &[]);
    stays(UNIT, "from b import *\nfrom a import y\n\ny\n", &[]);
}

#[test]
fn isort_comments_are_obeyed() {
    stays(UNIT, "import sys  # isort: skip\nimport os\n\nos, sys\n", &[]);
    stays(UNIT, "# isort: skip_file\nimport sys\nimport os\n\nos, sys\n", &[]);
}

#[test]
fn a_bare_f_string_does_not_become_a_docstring() {
    stays(UNIT, "def f():\n    f\"text\"\n", &[]);
    assert_eq!(alone("x = f\"text\"\n"), "x = \"text\"\n");
}

#[test]
fn comments_are_never_lost() {
    let source = "# top\nimport os  # why\n\n\ndef f():\n    pass  # later\n";
    let done = formatted(UNIT, source, &[]).expect("formatted");
    for comment in ["# top", "# why", "# later"] {
        assert!(done.text().contains(comment), "{comment} is gone");
    }
}

#[test]
fn line_ends_and_the_mark_stay() {
    assert_eq!(alone("x=1\r\ny=2\r\n"), "x = 1\r\ny = 2\r\n");
    assert_eq!(alone("\u{feff}x=1\n"), "\u{feff}x = 1\n");
    stays(UNIT, "\u{feff}x = 1\n", &[]);
}

#[test]
fn a_file_that_cannot_be_parsed_is_refused() {
    assert!(formatted(UNIT, "def (:\n", &[]).is_err());
}
