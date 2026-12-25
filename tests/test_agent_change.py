"""Reviewed agent changes: proposals are staged and checked, and only the operator applies them."""

import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

import pytest
from test_dev import VECTOR

from vector2.devtools.guard import change as agent_change, store as guard_store
from vector2.devtools.guard.policy import Policy
from vector2.devtools.guard.guard import Guard
from vector2.devtools.scaffold.new import new_project

PASSING = "def test_new_rule():\n    assert 1 + 1 == 2\n"
FAILING = "def test_new_rule():\n    assert False\n"


@pytest.fixture
def project(tmp_path):
    if sys.platform != "linux":
        pytest.skip("Guard runs only on Linux")
    new_project("sample", tmp_path)
    root = tmp_path / "sample"
    (root / "vector.guard.toml").write_text("forbidden_imports = []\n")
    guard_store.approve(root, guard_store.preview(root)["digest"])
    return root


def tree(root):
    return {str(path.relative_to(root)): path.read_bytes()
            for path in root.rglob("*") if path.is_file() and ".vector" not in path.parts}


def proposal(path=None, content=PASSING, **extra):
    arguments = {"reason": "Add one passing test.", "files": [{"path": path or "tests/test_new_rule.py",
                                                              "content": content}]}
    arguments.update(extra)
    return arguments


@pytest.mark.parametrize("arguments", [
    proposal("features/../../escape.py"), proposal("/etc/escape.py"), proposal("app.py"),
    proposal("tests/readme.txt"), proposal("features/secrets/unit.py"), proposal("vector.guard.toml"),
    proposal("tests/test_a.py", content="x" * (agent_change._FILE_LIMIT + 1)),
    proposal(content="KEY = 'AKIAABCDEFGHIJKLMNOP'\n"),
    {"reason": "   ", "files": []}, {"reason": "x"}, {"reason": "x", "files": [], "shell": "ls"},
    {"reason": "x", "generate": {"kind": "service", "name": "reports"}},
    {"reason": "x", "generate": {"kind": "unit", "name": "reports"},
     "files": [{"path": "features/reports/unit.py", "content": ""}]},
    # Folders the static walker skips would hide the file from every check.
    proposal("features/build/unit.py"), proposal("features/Vendor/unit.py"),
    proposal("tests/target/test_a.py"), proposal("features/dist/x/unit.py"),
    {"reason": "x", "generate": {"kind": "unit", "name": "build"}},
    {"reason": "x", "generate": {"kind": "unit", "name": "node_modules"}},
])
def test_unsafe_proposals_are_refused(arguments):
    assert agent_change.valid_arguments(arguments) is False


def test_valid_shapes_are_accepted():
    assert agent_change.valid_arguments(proposal())
    assert agent_change.valid_arguments({"reason": "Add a unit.", "generate": {"kind": "unit", "name": "reports"}})


def test_propose_leaves_project_unchanged_and_apply_needs_the_operator(project):
    before = tree(project)
    result = agent_change.propose(project, proposal(), Policy(allow_tests=True))
    assert result["decision"] == "ALLOW", result
    assert result["tests"] == "passed"
    assert tree(project) == before
    assert agent_change.summaries(project)[0]["status"] == "pending"

    denied = agent_change.apply(project, result["id"], lambda: False)
    assert denied["decision"] == "DENY" and denied["codes"] == ["G003"]
    assert tree(project) == before

    applied = agent_change.apply(project, result["id"], lambda: True)
    assert applied["decision"] == "ALLOW", applied
    assert (project / "tests/test_new_rule.py").read_text() == PASSING
    assert agent_change.summaries(project)[0]["status"] == "applied"
    with pytest.raises(ValueError):
        agent_change.apply(project, result["id"], lambda: True)


def test_failing_tests_are_recorded_and_never_applied(project):
    before = tree(project)
    result = agent_change.propose(project, proposal(content=FAILING), Policy(allow_tests=True))
    assert result["decision"] == "DENY" and "G006" in result["codes"]
    assert agent_change.summaries(project)[0]["status"] == "failed_checks"
    applied = agent_change.apply(project, result["id"], lambda: True)
    assert applied["decision"] == "DENY" and "G006" in applied["codes"]
    assert tree(project) == before


def test_stale_base_is_refused_and_tampered_record_is_refused(project):
    result = agent_change.propose(project, proposal(), Policy())
    assert result["tests"] == "deferred"
    (project / "features" / "extra.py").write_text("VALUE = 1\n")
    stale = agent_change.apply(project, result["id"], lambda: True)
    assert stale == {"decision": "DENY", "codes": ["G008"], "message": stale["message"]}
    assert not (project / "tests/test_new_rule.py").exists()

    (project / "features" / "extra.py").unlink()
    store = project / ".vector" / "guard" / "proposals"
    record_path = store / f"{result['id']}.json"
    record = json.loads(record_path.read_text())
    record["changes"][0]["content"] = "def test_other():\n    assert True\n"
    record_path.write_text(json.dumps(record))
    with pytest.raises(ValueError):
        agent_change.apply(project, result["id"], lambda: True)


def test_generated_unit_lands_in_features(project):
    result = agent_change.propose(project, {"reason": "Add reports unit.",
                                            "generate": {"kind": "unit", "name": "reports"}}, Policy())
    assert result["decision"] == "ALLOW", result
    applied = agent_change.apply(project, result["id"], lambda: True)
    assert applied["decision"] == "ALLOW", applied
    assert (project / "features" / "reports" / "unit.py").is_file()


def test_failed_commit_restores_earlier_files(project):
    (project / "tests" / "test_dir.py").mkdir()
    record = {"generate": None, "changes": [{"path": "tests/test_first.py", "content": PASSING},
                                            {"path": "tests/test_dir.py", "content": PASSING}]}
    with pytest.raises(ValueError):
        agent_change._commit(project, record)
    assert not (project / "tests/test_first.py").exists()


def operator(root, *args):
    return subprocess.run([VECTOR, "agent", *args], cwd=root, text=True, capture_output=True, timeout=180)


def test_cli_apply_is_refused_without_a_terminal_and_works_through_one(project, tmp_path):
    change = tmp_path / "change.json"
    change.write_text(json.dumps(proposal()))
    pending = operator(project, "propose", str(change))
    assert pending.returncode == 0, pending.stderr
    proposal_id = json.loads(pending.stdout)["id"]
    refused = subprocess.run([VECTOR, "agent", "apply", proposal_id], cwd=project, text=True,
                             input="APPROVE\n", capture_output=True, timeout=180)
    assert refused.returncode == 1 and "interactive terminal" in refused.stderr
    assert not (project / "tests/test_new_rule.py").exists()
    assert json.loads(operator(project, "list").stdout)["proposals"][0]["status"] == "pending"

    pty = pytest.importorskip("pty")
    master, terminal = pty.openpty()
    try:
        with subprocess.Popen([VECTOR, "agent", "apply", proposal_id], cwd=project, stdin=terminal,
                              stdout=subprocess.PIPE, stderr=terminal) as process:
            os.write(master, b"APPROVE\n")
            output, _ = process.communicate(timeout=180)
    finally:
        os.close(terminal)
        os.close(master)
    assert process.returncode == 0, output
    assert json.loads(output)["decision"] == "ALLOW"
    assert (project / "tests/test_new_rule.py").read_text() == PASSING


def test_reject_and_guard_visibility(project):
    result = agent_change.propose(project, proposal(), Policy())
    assert agent_change.reject(project, result["id"])["decision"] == "ALLOW"
    assert agent_change.summaries(project)[0]["status"] == "rejected"
    assert Guard(project, Policy(role="coding", level="write")).visible("propose_change")
    assert not Guard(project, Policy(role="coding", level="read")).visible("propose_change")
    assert not Guard(project, Policy(role="security", level="write")).visible("propose_change")
    (project / "vector.guard.toml").write_text('deny_tools = ["propose_change"]\n')
    guard_store.approve(project, guard_store.preview(project)["digest"])
    assert not Guard(project, Policy(role="coding", level="write")).visible("propose_change")


def marking(marker):
    return f"open({str(marker)!r}, 'w').close()\n\n" + PASSING


@pytest.mark.parametrize("rules", ['review_tools = ["run_tests"]\n', 'deny_tools = ["run_tests"]\n'])
def test_propose_runs_no_agent_code_when_the_rules_hold_tests_back(project, tmp_path, rules):
    (project / "vector.guard.toml").write_text(rules)
    guard_store.approve(project, guard_store.preview(project)["digest"])
    marker = tmp_path / "ran"
    result = agent_change.propose(project, proposal(content=marking(marker)), Policy(allow_tests=True))
    assert result["tests"] == "deferred"
    assert not marker.exists()


def test_propose_runs_no_agent_code_after_a_failed_static_check(project, tmp_path):
    (project / "vector.guard.toml").write_text('forbidden_imports = ["subprocess"]\n')
    guard_store.approve(project, guard_store.preview(project)["digest"])
    marker = tmp_path / "ran"
    content = "import subprocess\n" + marking(marker)
    result = agent_change.propose(project, proposal(content=content), Policy(allow_tests=True))
    assert result["decision"] == "DENY" and result["tests"] == "deferred"
    assert not marker.exists()


def test_a_forged_record_with_a_fresh_digest_is_refused(project, tmp_path):
    staged = Path(tempfile.gettempdir()) / "escape.py"
    staged.unlink(missing_ok=True)
    result = agent_change.propose(project, proposal(), Policy())
    record_path = project / ".vector" / "guard" / "proposals" / f"{result['id']}.json"
    record = json.loads(record_path.read_text())
    record["changes"][0]["path"] = "../escape.py"
    record["digest"] = agent_change._digest(record)
    record_path.write_text(json.dumps(record))
    with pytest.raises(ValueError):
        agent_change.apply(project, result["id"], lambda: True)
    assert not (tmp_path / "escape.py").exists()
    assert not staged.exists()
