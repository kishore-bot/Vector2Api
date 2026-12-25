"""Violation corpus for the offline Guard task checks."""

import json

import pytest

from vector2.devtools.guard.task import MESSAGES, check_task
from vector2.devtools.scaffold.new import new_project
from vector2.data.migrate import history


@pytest.fixture
def project(tmp_path):
    new_project("shop", tmp_path)
    return tmp_path / "shop"


def _table(columns, rules=None, indexes=None):
    return {"columns": columns, "rules": rules or {}, "indexes": indexes or {}}


def _snapshots(project, *revisions):
    previous = []
    folder = project / "migrations"
    folder.mkdir()
    for index, schema in enumerate(revisions, 1):
        payload = {
            "format": 1,
            "version": index,
            "name": f"version_{index}",
            "schema": schema,
            "parent": previous[-1]["checksum"] if previous else "",
            "renames": {},
        }
        payload["checksum"] = history.digest(payload)
        (folder / f"{index:04d}_version_{index}.json").write_text(json.dumps(payload), encoding="utf-8")
        previous.append(payload)
    return folder


@pytest.fixture
def snapshot():
    return {
        history.KEYS: _table(
            {"tenant": "text NOT NULL", "route": "text NOT NULL", "key": "text NOT NULL",
             "digest": "text NOT NULL", "answer": "text", "made": "timestamp with time zone NOT NULL DEFAULT now()"},
            {"vector2_idempotency_pkey": "PRIMARY KEY (tenant, route, key)"},
        ),
        "orders": _table(
            {"id": "bigint NOT NULL", "label": "text", "state": "text", "count": "bigint"},
            {"orders_pkey": "PRIMARY KEY (id)", "order_label": "CHECK ((octet_length(label) >= 1))",
             "order_state": "CHECK ((state = ANY (ARRAY['preparing'::text, 'ready'::text])))",
             "order_count": "CHECK (((count >= '-5'::integer) AND (count <= 10)))"},
            {"ix": " USING btree (id)"},
        ),
    }


def test_generated_project_and_safe_p21_history(project, snapshot):
    updated = snapshot | {"orders": _table(
        snapshot["orders"]["columns"] | {"more": "text"}, snapshot["orders"]["rules"], snapshot["orders"]["indexes"]
    )}
    _snapshots(project, snapshot, updated)
    with (project / "app.py").open("a", encoding="utf-8") as stream:
        stream.write("\nraise RuntimeError('task checks must not import app.py')\n")
    assert check_task(project) == []


@pytest.mark.parametrize(("old", "new", "code"), [
    ("@query(public=True)", "@query", "G203"),
    ("name: str", "name", "G211"),
    ("self, name", "self, *, name", "G211"),
    ("self, name", "self, /, *, name", "G211"),
    ("self, name", "*, name", "G211"),
    ("public=True", "public=True, path='/missing/{arg}'", "G211"),
    ("public=True", "public=True, path='missing-slash'", "G211"),
    ("public=True", "public=True, path='/{name}'", "G211"),
    ("    @query", "    @staticmethod\n    @query", "G211"),
    ("@query(public=True)", "@query(public=True)\n    @query(public=True)", "G211"),
])
def test_task_reports_static_security_and_signature_violations(project, old, new, code):
    path = project / "features" / "hello" / "unit.py"
    source = path.read_text(encoding="utf-8")
    path.write_text(source.replace(old, new), encoding="utf-8")
    codes = check_task(project)
    assert code in codes
    assert len(codes) == len(set(codes))
    assert set(codes) <= MESSAGES.keys()


def test_duplicate_route_shapes(project):
    path = project / "features" / "hello" / "unit.py"
    with path.open("a", encoding="utf-8") as stream:
        stream.write("""
    @query(public=True, path="/item/{name}")
    def first(self, name: str) -> str:
        return name

    @query(public=True, path="/item/{other}")
    def second(self, other: str) -> str:
        return other
""")
    assert check_task(project) == ["G212"]


def test_shadowed_contract_member(project):
    path = project / "features" / "hello" / "unit.py"
    with path.open("a", encoding="utf-8") as stream:
        stream.write("\n    greet = None\n")
    assert check_task(project) == ["G212"]


def test_routes_must_belong_to_the_app(project):
    (project / "app.py").write_text("from vector2 import App\napp = App()\n", encoding="utf-8")
    assert check_task(project) == ["G210"]


def test_native_page_is_an_app_route(project):
    (project / "app.py").write_text("""
from vector2 import App, Model, key, query, unit

class Order(Model):
    id: int = key()

@unit
class Orders:
    recent = query(Order, public=True).newest().page()

app = App(Orders)
""", encoding="utf-8")
    assert check_task(project) == []


def test_task_does_not_scan_past_unreadable_source(project):
    (project / "bad.py").write_text("def malformed(\n", encoding="utf-8")
    assert "G200" in check_task(project)


def test_destructive_history_denied_even_with_valid_checksums(project, snapshot):
    _snapshots(project, snapshot, {history.KEYS: snapshot[history.KEYS]})
    assert check_task(project) == ["G221"]


def test_modified_system_table_denied_even_in_initial_snapshot(project, snapshot):
    snapshot[history.KEYS]["columns"]["answer"] = "bigint"
    _snapshots(project, snapshot)
    assert check_task(project) == ["G221"]


@pytest.mark.parametrize("bad_rule", [
    "CHECK ()",
    "CHECK ((missing >= 1))",
    "CHECK ((length(label) >= 1))",
    "PRIMARY KEY (missing)",
    "FOREIGN KEY (id) REFERENCES missing(id)",
])
def test_unsupported_migration_definitions_fail_closed(project, snapshot, bad_rule):
    snapshot["orders"]["rules"]["bad"] = bad_rule
    _snapshots(project, snapshot)
    assert check_task(project) == ["G220"]


def test_history_must_have_valid_names_versions_and_digests(project, snapshot):
    folder = _snapshots(project, snapshot)
    migration = folder / "0001_version_1.json"
    original = migration.read_text(encoding="utf-8")
    migration.write_text(original.replace('"format": 1', '"format": 1, "format": 1'), encoding="utf-8")
    assert check_task(project) == ["G220"]
    migration.write_text(original.replace('"answer": "text"', '"answer": "bigint"'), encoding="utf-8")
    assert check_task(project) == ["G220"]
    migration.write_text(original, encoding="utf-8")
    migration.rename(folder / "0002_version_1.json")
    assert check_task(project) == ["G220"]


def test_migration_links_are_refused(project, snapshot, tmp_path):
    folder = _snapshots(project, snapshot)
    migration = folder / "0001_version_1.json"
    outside = migration.rename(tmp_path / "outside.json")
    try:
        migration.symlink_to(outside)
    except OSError:
        pytest.skip("Symbolic links are unavailable")
    assert check_task(project) == ["G200", "G220"]
    migration.unlink()
    folder.rmdir()
    folder.symlink_to(tmp_path, target_is_directory=True)
    assert check_task(project) == ["G200", "G220"]


def test_oversized_migration_is_refused(project, snapshot):
    folder = _snapshots(project, snapshot)
    migration = folder / "0001_version_1.json"
    with migration.open("ab") as stream:
        stream.write(b" " * (128 * 1024))
    assert check_task(project) == ["G220"]
