//! Easy ways around the Python rules: the spelling that passed before, and a
//! harmless text near it.

use super::{py, rules};

/// A change from `x = 1`, so that all of `after` is new.
fn new(after: &str) -> Vec<&'static str> {
    py("x = 1\n", after)
}

#[test]
fn any_mark_with_allow_keeps_it() {
    let job = "from vector2 import unit\nfrom vector2.jobs import job\n\
@unit\nclass Nightly:\n    @job(every=\"1h\", allow=\"jobs.run\")\n    async def sweep(self): pass\n";
    assert_eq!(py(job, &job.replace(", allow=\"jobs.run\"", "")), ["auth.allow_removed"]);
    assert!(py(job, &job.replace("1h", "2h")).is_empty());
}

#[test]
fn guards_of_the_app_and_of_a_renamed_unit() {
    let app = "app = App(Orders, guards=(Owner,))\n";
    assert_eq!(py(app, "app = App(Orders)\n"), ["auth.guard_removed"]);
    assert!(py(app, "app = App(Orders, Buys, guards=(Owner,))\n").is_empty());
    let unit = "from vector2 import unit\n@unit(guards=(Owner,))\nclass Orders:\n    \
async def mine(self): pass\n";
    let renamed = unit.replace("class Orders", "class Buys");
    assert_eq!(py(unit, &renamed.replace("(guards=(Owner,))", "")), ["auth.guard_removed"]);
    assert!(py(unit, &renamed).is_empty());
}

#[test]
fn one_feature_cannot_hide_the_loss_of_another() {
    let held = "feature = Feature(Orders, guards=(Owner,))\n";
    let lost = "feature = Feature(Orders)\n";
    let kept = "feature = Feature(Orders, guards=(Owner,))\n# same\n";
    let found = rules(&[
        ("features/orders/web.py", Some(held), Some(lost)),
        ("features/buys/web.py", Some(held), Some(kept)),
    ]);
    assert_eq!(found, ["auth.guard_removed"]);
}

#[test]
fn keys_by_other_names() {
    for one in [
        "SECRET_KEY = \"k9q2mzv81xlq\"\n",
        "cfg[\"password\"] = \"hunter2hunter\"\n",
        "c = {\"SIGNING_KEY\": \"k9q2mzv81xlq\"}\n",
        "ENCRYPTION_KEY = \"k9q2mzv81xlq\"\n",
    ] {
        assert_eq!(new(one), ["secret.guess"], "{one}");
    }
    assert!(new("SORT_KEY = \"created_at\"\ncfg[\"password_field\"] = \"new_password\"\n").is_empty());
}

#[test]
fn checks_switched_off_without_a_call() {
    for one in [
        "import ssl\nssl._create_default_https_context = ssl._create_unverified_context\n",
        "from ssl import CERT_NONE\nctx.verify_mode = CERT_NONE\n",
        "class Http:\n    verify: bool = False\n",
        "def get(url, verify=False):\n    pass\n",
        "def get(url, *, verify_ssl=False):\n    pass\n",
    ] {
        assert_eq!(new(one), ["tls.off"], "{one}");
    }
    let fine = "import ssl\nctx.verify_mode = ssl.CERT_REQUIRED\ndef get(url, verify=True):\n    pass\n";
    assert!(new(fine).is_empty());
}

#[test]
fn sql_in_lower_case_grown_and_joined() {
    for one in [
        "q = \"delete from \" + t\n",
        "q = f\"select * from {t}\"\n",
        "q = \"SELECT * FROM t \" f\"WHERE a = {x}\"\n",
        "sql = \"select id from t\"\nsql += part\n",
        "q = \" \".join([\"select * from\", t])\n",
    ] {
        assert_eq!(new(one), ["sql.assembled"], "{one}");
    }
    let fine = "m = \"Delete the file \" + name\nn = f\"Select a file from {folder}\"\ntotal += part\n";
    assert!(new(fine).is_empty());
}

#[test]
fn a_sum_of_fixed_texts_is_fixed() {
    let sql = "q = \"SELECT * \" + \"FROM t \" + \"WHERE a = 1\"\n";
    assert_eq!(new(sql), ["sql.raw"]);
    assert!(new("m = \"one \" + \"two \" + \"three\"\n").is_empty());
}

#[test]
fn marks_from_a_star_import_or_the_project() {
    for from in ["from vector2 import *", "from app.web import query", "from .web import query"] {
        let route = format!("{from}\n@query(allow=\"orders.read\")\nasync def mine(): pass\n");
        let open = route.replace("allow=\"orders.read\"", "");
        assert_eq!(py(&route, &open), ["auth.allow_removed"], "{from}");
    }
    let other = "from click import command\n@command(allow=\"a\")\ndef run(): pass\n";
    assert!(py(other, &other.replace("allow=\"a\"", "")).is_empty());
}
