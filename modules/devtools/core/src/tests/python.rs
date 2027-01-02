use super::{py, rules};

const ROUTE: &str = "from vector2 import unit, query\n\
@unit(guards=(Owner,))\n\
class Orders:\n    \
@query(allow=\"orders.read\", rate=Rate(10))\n    \
async def mine(self, tenant: str) -> list:\n        \
return await self.repo.of(tenant)\n";

fn changed(from: &str, to: &str) -> Vec<&'static str> {
    assert!(ROUTE.contains(from), "{from}");
    py(ROUTE, &ROUTE.replace(from, to))
}

#[test]
fn protections_that_are_taken_away() {
    assert_eq!(changed("allow=\"orders.read\", ", ""), ["auth.allow_removed"]);
    assert_eq!(changed("\"orders.read\"", "\"orders.all\""), ["auth.allow_changed"]);
    assert_eq!(changed("rate=Rate(10)", "public=True, rate=Rate(10)"), ["auth.public"]);
    assert_eq!(changed("Rate(10)", "Rate(1000)"), ["limit.raised"]);
    assert_eq!(changed("(guards=(Owner,))", ""), ["auth.guard_removed"]);
    assert_eq!(changed("of(tenant)", "of()"), ["tenant.unused"], "the parameter stays, its use is gone");
    let lost = ROUTE.replace(", tenant: str", "").replace("of(tenant)", "of()");
    assert_eq!(py(ROUTE, &lost), ["tenant.dropped"]);
}

#[test]
fn harmless_changes_say_nothing() {
    assert!(changed("Rate(10)", "Rate(5)").is_empty());
    assert!(changed("return await", "# a comment\n        return await").is_empty());
    assert!(py(ROUTE, ROUTE).is_empty());
    assert!(changed("async def mine", "async def of_mine").is_empty());
}

#[test]
fn a_moved_route_cannot_lose_its_permission() {
    let new = ROUTE.replace("allow=\"orders.read\", ", "");
    let found = rules(&[
        ("features/orders/unit.py", Some(ROUTE), None),
        ("features/orders/web.py", None, Some(&new)),
    ]);
    assert_eq!(found, ["auth.allow_removed"]);
}

#[test]
fn secrets_sql_tls_and_logs() {
    let key = concat!("x = 1\nKEY = \"ghp_", "abcdefghijklmnopqrstuvwxyz\"\n");
    assert_eq!(py("x = 1\n", key), ["secret.code"]);
    assert_eq!(py("x = 1\n", "db_password = \"hunter2hunter\"\n"), ["secret.guess"]);
    for off in ["jwt.decode(t, algorithms=[\"none\"])\n", "encode(t, algorithm=\"none\")\n",
                "decode(t, options={\"verify_signature\": False})\n", "ctx.check_hostname = False\n",
                "ctx.verify_mode = ssl.CERT_NONE\n", "ssl._create_unverified_context()\n"] {
        assert_eq!(py("x = 1\n", off), ["tls.off"], "{off}");
    }
    assert_eq!(py("x = 1\n", "q = \"SELECT * FROM t WHERE a = \" + a + \" AND b = \" + b\n").iter()
        .filter(|id| **id == "sql.assembled").count(), 1);
    assert!(py("x = 1\n", "password = \"<your password>\"\nlabel = \"password\"\n").is_empty());
    assert_eq!(py("x = 1\n", "q = f\"SELECT * FROM t WHERE id = {x}\"\n"), ["sql.assembled"]);
    assert_eq!(py("x = 1\n", "q = \"SELECT * FROM t\"\n"), ["sql.raw"]);
    assert!(py("x = 1\n", "m = f\"Update your profile, {name}\"\n").is_empty());
    assert!(py("x = 1\n", "db.sql(t\"SELECT * FROM t WHERE id = {x}\")\n").is_empty());
    assert_eq!(py("x = 1\n", "get(url, verify=False)\n"), ["tls.off"]);
    assert_eq!(py("x = 1\n", "log.info(\"in\", password)\n"), ["log.secret"]);
    assert!(py("x = 1\n", "log.info(\"signed in\", user_id)\n").is_empty());
    assert!(py("get(u, verify=False)\n", "get(u, verify=False)\n# same\n").is_empty());
}

#[test]
fn borders_between_features() {
    let found = rules(&[
        ("features/orders/unit.py", Some(""), Some("from features.payments.repo import Repo\n")),
        ("features/payments/api.py", None, Some("x = 1\n")),
    ]);
    assert_eq!(found, ["border.import"]);
    let fine = rules(&[
        ("features/orders/unit.py", Some(""), Some("from features.payments.api import P\n")),
        ("features/payments/api.py", None, Some("x = 1\n")),
    ]);
    assert!(fine.is_empty());
}

#[test]
fn a_file_that_cannot_be_read_is_said() {
    assert_eq!(py("x = 1\n", "def (:\n"), ["file.unread"]);
    let deep = format!("x = {}1\n", "1 + ".repeat(40_000));
    assert!(py("x = 1\n", &deep).is_empty(), "a long sum must not end the process");
    assert!(py("x = 1\n", "lazy import json\nx = [*a for a in b]\n").is_empty(), "Python 3.15");
}

#[test]
fn an_answer_holds_no_secret() {
    for line in [
        "features/a.py:12  db_password = \"hunter2hunter\"",
        "connect(host=\"x\", password=\"hunter2hunter\")",
        "password: str = \"hunter2hunter\"",
        "TOKEN=hunter2hunter",
        "url = \"postgres://me:hunter2hunter@db/x\"",
        r#"{"password": "ab\"hunter2hunter"}"#,
        r#"{\"password\": \"hunter2hunter\"}"#,
        r#"{"path": "C:\\dir\\", "password": "hunter2hunter"}"#,
        r#"{"password": "hunter2hunter\\"}"#,
        r#"{"password": "hunter2hunter"#,
        "Authorization: Bearer hunter2hunter",
        r#"headers = {"Authorization": "Bearer hunter2hunter"}"#,
        "Cookie: session=hunter2hunter; path=/",
    ] {
        let shown = crate::credentials::redact(line);
        assert!(!shown.contains("hunter2"), "{shown}");
    }
    for plain in [
        "Authorization: bearer tokens only",
        "def f(cookie: str, authorization: Header) -> None:",
        r#"allow = "authorization", other = "kept""#,
    ] {
        assert_eq!(crate::credentials::redact(plain), plain);
    }
}
