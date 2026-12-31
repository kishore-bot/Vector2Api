//! Point 4: every way an import that looks unused is not.

use super::{alone, formatted, stays};

const UNIT: &str = "features/shop/unit.py";

#[test]
fn what_is_certainly_unused_goes() {
    assert_eq!(alone("import os\n\nx = 1\n"), "x = 1\n");
    assert_eq!(alone("from typing import List\n\nx = 1\n"), "x = 1\n");
    assert_eq!(alone("import os\nimport os\n\nprint(os.sep)\n"), "import os\n\nprint(os.sep)\n");
}

#[test]
fn an_app_below_the_root_keeps_what_others_need() {
    let unit = "apps/shop/features/shop/unit.py";
    let base = ("apps/shop/features/shop/base.py", "Money = int\n");
    let other = [("apps/shop/features/pay/unit.py", "from features.shop.unit import List\n\nList\n")];
    stays(unit, "from typing import List\n", &other);
    stays(unit, "from features.shop.base import Money\n\nx = 1\n", &[base]);
}

#[test]
fn a_package_that_only_this_file_loads_stays() {
    stays(UNIT, "from django_things import signals\n\nx = 1\n", &[]);
    stays("main.py", "from installed_pkg import app\n", &[("a/b.py", "import installed_pkg\n")]);
}

#[test]
fn a_double_that_decides_which_name_counts_stays() {
    stays(UNIT, "import os

os = None
import os

os
", &[]);
    stays(UNIT, "from a import x
from b import x
from a import x

x
", &[]);
}

#[test]
fn init_and_api_give_names_on() {
    stays("features/shop/__init__.py", "from .unit import Shop\n", &[]);
    stays("features/shop/api.py", "from typing import List\n", &[]);
}

#[test]
fn an_import_for_its_effect_stays() {
    stays(UNIT, "import readline\n\nx = 1\n", &[]);
    stays(UNIT, "import sentry_setup\n\nx = 1\n", &[]);
    let signals = [("features/shop/signals.py", "x = 1\n")];
    stays(UNIT, "from . import signals\n\nx = 1\n", &signals);
    stays(UNIT, "from features.shop import signals\n\nx = 1\n", &signals);
}

#[test]
fn an_own_module_that_nobody_else_loads_stays() {
    let base = ("features/shop/base.py", "Money = int\n");
    stays(UNIT, "from features.shop.base import Money\n\nx = 1\n", &[base]);
    // A test and a TYPE_CHECKING block do not load a module in the app.
    let test = ("tests/test_base.py", "import features.shop.base\n");
    let typed = ("features/x.py", "if TYPE_CHECKING:\n    import features.shop.base\n");
    stays(UNIT, "from features.shop.base import Money\n\nx = 1\n", &[base, test, typed]);
}

#[test]
fn a_name_that_another_file_takes_stays() {
    let other = [("features/pay/unit.py", "from features.shop.unit import List\n\nList\n")];
    stays(UNIT, "from typing import List\n", &other);
    let patched = [("tests/test_shop.py", "patch(\"features.shop.unit.sleep\")\n")];
    stays(UNIT, "from time import sleep\n", &patched);
}

#[test]
fn a_started_file_keeps_what_a_server_asks_for() {
    let other = [("shop/app.py", "app = 1\n"), ("x.py", "import shop.app\n")];
    stays("main.py", "from shop.app import app\n", &other);
}

#[test]
fn names_in_texts_and_type_checking_count() {
    stays(UNIT, "from decimal import Decimal\n\n\ndef f(a: \"Decimal\") -> None:\n    return a\n", &[]);
    stays(
        UNIT,
        "from typing import TYPE_CHECKING\n\nif TYPE_CHECKING:\n    from decimal import Decimal\n\n\ndef f(a: \"list[Decimal]\"):\n    return a\n",
        &[],
    );
    stays(UNIT, "from decimal import Decimal\n\n__all__ = [\"Decimal\"]\n", &[]);
}

#[test]
fn a_class_that_is_only_injected_stays() {
    stays(
        UNIT,
        "from smtplib import SMTP\n\nfrom vector2 import unit\n\n\n@unit\nclass Shop:\n    mail: SMTP\n",
        &[],
    );
}

#[test]
fn comments_keep_an_import() {
    stays(UNIT, "import os  # noqa\n", &[]);
    stays(UNIT, "import os  # vector2: keep\n", &[]);
    stays(UNIT, "# vector2: keep\nimport os\n", &[]);
    stays(UNIT, "from typing import (\n    List,  # the old one\n)\n", &[]);
    stays(UNIT, "# ruff: noqa\nimport os\n", &[]);
}

#[test]
fn explicit_and_future_imports_stay() {
    stays(UNIT, "from typing import List as List\n", &[]);
    stays(UNIT, "from __future__ import annotations\n\nx = 1\n", &[]);
}

#[test]
fn imports_in_try_and_in_branches_stay_apart() {
    stays(
        UNIT,
        "try:\n    import json\n    import json\nexcept ImportError:\n    json = None\n",
        &[],
    );
    // One in each branch is not the same import twice.
    let branches = "import sys\n\nif sys.platform:\n    import json\nelse:\n    import json\n\njson\n";
    assert_eq!(alone(branches), branches);
}

#[test]
fn nothing_goes_when_the_project_is_not_known() {
    let done = formatted("x/unit.py", "import os\n", &[("x/broken.py", "def (:\n")]).map_err(drop);
    assert_eq!(done.map(|done| done.text().to_owned()), Ok("import os\n".to_owned()));
}

#[test]
fn two_files_do_not_count_on_each_other() {
    let base = ("m/base.py", "x = 1\n");
    let one = "from m.base import x\n";
    // The other file still imports the module: it may go here.
    let first = formatted("a/one.py", one, &[base, ("b/two.py", one)]).map(|done| done.text().to_owned());
    assert_eq!(first, Ok(String::new()));
    // Now that the first one is empty, the second has to keep it.
    stays("b/two.py", one, &[base, ("a/one.py", "")]);
}

#[test]
fn a_script_does_not_make_a_module_loaded() {
    let base = ("features/shop/base.py", "Money = int\n");
    let source = "from features.shop.base import Money\n\nx = 1\n";
    let import = "import features.shop.base\n";
    let guarded = "import features.shop.base\n\nif __name__ == \"__main__\":\n    pass\n";
    let scripts = [
        ("seed.py", import),
        ("scripts/seed.py", import),
        ("services/pay/tools/fill.py", import),
        ("features/pay/fill.py", guarded),
    ];
    for script in scripts {
        stays(UNIT, source, &[base, script]);
    }
    // The file that starts the app is one, also with such a block.
    for app in [("app.py", guarded), ("services/shop/main.py", import)] {
        let done = formatted(UNIT, source, &[base, app]).map(|done| done.text().to_owned());
        assert_eq!(done.as_deref(), Ok("x = 1\n"), "{}", app.0);
    }
    // And a file at the top that the app imports.
    let top = [("wiring.py", import), ("app.py", "import wiring\n")];
    let done = formatted(UNIT, source, &[base, top[0], top[1]]).map(|done| done.text().to_owned());
    assert_eq!(done.as_deref(), Ok("x = 1\n"));
}
