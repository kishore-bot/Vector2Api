"""The task scope, and the new tools behind the Guard. Linux only, as the Guard is."""

import io
import json
import subprocess
import sys

import pytest
from context_shop import edit, make
from test_mcp_cli import session

from vector2.devtools.guard import change as agent_change, store as guard_store
from vector2.cli import agent_hook
from vector2.cli.agent_config import _OLD_BLOCKS, _instructions
from vector2.devtools.guard.policy import Policy
from vector2.devtools.context import scope
from vector2.devtools.context.review import review
from vector2.devtools.guard.guard import Guard

pytestmark = pytest.mark.skipif(sys.platform != "linux", reason="Guard runs only on Linux")
ALLOW = ["features/orders", "tests/test_orders.py"]


@pytest.fixture
def shop(tmp_path):
    return make(tmp_path)


def answer(result):
    return json.loads(result["result"]["content"][0]["text"])


def hook(monkeypatch, capsys, root, tool, arguments, client="claude"):
    monkeypatch.chdir(root)
    event = json.dumps({"tool_name": tool, "tool_input": arguments, "cwd": str(root)}).encode()
    monkeypatch.setattr(sys, "stdin", type("In", (), {"buffer": io.BytesIO(event)}))
    assert agent_hook.pre_tool(client) == 0
    return json.loads(capsys.readouterr().out).get("hookSpecificOutput", {}).get("permissionDecisionReason")


# The tools, over the real MCP server


def test_a_reading_agent_gets_the_four_tools(shop):
    tools, results = session(shop, [], [
        ("find_code", {"task": "charge the card"}), ("who_uses", {"name": "Orders.show"}), ("decisions", {}),
        ("check_code", {}), ("find_code", {"task": "x\ny"}), ("who_uses", {"name": "../app"}),
    ])
    assert {"find_code", "who_uses", "decisions", "check_code"} <= tools and "propose_change" not in tools
    found, users, decisions, checked = map(answer, results[:4])
    assert found["belongs_to"][0]["feature"] == "features/payments" and users["routes"] and decisions["decisions"] == []
    assert checked["status"] == "accepted", checked
    assert [result["error"]["code"] for result in results[4:]] == [-32602, -32602]


def test_a_refusal_names_file_line_and_fix(shop):
    edit(shop, "features/payments/unit.py", "from features.orders.unit import Orders",
         "from features.orders.unit import Orders\nfrom features.orders.models import Order")
    edit(shop, "features/payments/unit.py", "print(amount)", "self.last = amount")
    edit(shop, "features/payments/unit.py", "        self.log(order.total)", "        self.last = order")
    found = review(shop)
    assert found.status == "rejected"
    assert [(one.rule, one.file, one.line) for one in found.violations if one.rule in ("G104", "G106")] == [
        ("G106", "features/payments/unit.py", 2), ("G104", "features/payments/unit.py", 14)]
    assert all(one.fix for one in found.violations)


# The task


def test_a_task_limits_what_changes_and_the_shell_does_not_help(shop):
    scope.start(shop, "refunds", ALLOW)
    guard = Guard(shop, Policy(level="write"))
    assert guard.check("live")["codes"] == []
    edit(shop, "features/orders/unit.py", "full cents", "cents")
    (shop / "features/orders/refund.py").write_text("")
    assert scope.changed_outside(shop) == [] and guard.check("live")["codes"] == []
    subprocess.run(["sed", "-i", "s/card/purse/", "features/payments/unit.py"], cwd=shop, check=True)
    (shop / "notes.txt").write_text("x")
    (shop / "features/orders_old").mkdir()
    (shop / "features/orders_old/unit.py").write_text("")
    (shop / "app.py").unlink()
    assert scope.changed_outside(shop) == ["app.py", "features/orders_old/unit.py", "features/payments/unit.py", "notes.txt"]
    assert scope.CODE in guard.check("live")["codes"]
    assert {"app.py", "notes.txt"} <= {one.file for one in review(shop).violations if one.rule == scope.CODE}


@pytest.mark.parametrize("path", ("", ".", "/etc", "../other", "features/../app.py", "a\\b", ".vector/guard",
                                  "vector.guard.toml", ".git/hooks", "docs/decisions", "docs/decisions/0001-x.md"))
def test_a_task_cannot_open_everything(shop, path):
    with pytest.raises(ValueError):
        scope.start(shop, "all", [path])
    assert scope.current(shop) is None


def test_the_hook_stops_an_edit_outside_the_task(shop, monkeypatch, capsys):
    def tried(tool, arguments, client="claude"):
        return hook(monkeypatch, capsys, shop, tool, arguments, client)

    outside = {"file_path": str(shop / "features/payments/unit.py")}
    assert tried("Edit", outside) is None  # no task, no limit
    scope.start(shop, "refunds", ALLOW)
    (shop / "features/orders/way_out").symlink_to(shop / "features/payments")
    assert tried("Edit", {"file_path": str(shop / "features/orders/unit.py")}) is None
    assert tried("Write", {"file_path": "features/orders/new.py"}) is None
    assert tried("Write", {"file_path": str(shop.parent / "elsewhere.txt")}) is None
    for path in ("features/payments/unit.py", "features/orders/../payments/unit.py", "features/orders/way_out/unit.py",
                 "features/orders_old/unit.py", "app.py"):
        assert "outside the task" in tried("Write", {"file_path": path}), path
    assert "no file name" in tried("Edit", {"text": "x"})
    patch = "*** Begin Patch\n*** Update File: features/orders/unit.py\n*** Move to: features/payments/x.py\n*** End Patch"
    assert "outside the task" in tried("apply_patch", {"command": patch}, "codex")
    (shop / ".vector/guard/task.json").write_text("{}")
    assert "cannot read the running task" in tried("Edit", outside)


@pytest.mark.parametrize("command", ("vector agent task end", "vector agent  task start x --allow app.py",
                                     "python -m vector2.cli.main decision add x --why y", "vector decision confirm 0001",
                                     "echo x > docs/decisions/0001-x.md", "rm .vector/guard/task.json"))
def test_an_agent_cannot_give_itself_the_right(shop, monkeypatch, capsys, command):
    assert "protects operator settings" in hook(monkeypatch, capsys, shop, "Bash", {"command": command})


@pytest.mark.parametrize("arguments", (["agent", "task", "start", "x", "--allow", "app.py"], ["agent", "task", "end"]))
def test_the_operator_commands_need_a_terminal(shop, arguments):
    from test_dev import VECTOR

    done = subprocess.run([VECTOR, *arguments], cwd=shop, input="APPROVE\n", capture_output=True, text=True)
    assert done.returncode == 1 and "interactive terminal" in done.stderr and scope.current(shop) is None


def test_generated_units_and_proposals_obey_the_task(shop):
    policy = Policy(level="write")
    scope.start(shop, "refunds", ALLOW)
    assert scope.CODE in Guard(shop, policy).pre("create_unit", {"name": "billing"})["codes"]
    refused = agent_change.propose(shop, {"reason": "x", "files": [{"path": "features/payments/more.py", "content": ""}]},
                                   policy)
    assert refused["decision"] == "DENY" and refused["codes"] == [scope.CODE]
    assert [one["file"] for one in refused["violations"]] == ["features/payments/more.py"]
    allowed = agent_change.propose(shop, {"reason": "x", "files": [{"path": "features/orders/more.py", "content": "A = 1\n"}]},
                                   policy)
    assert allowed["decision"] == "ALLOW", allowed
    # A proposal made before the task began does not slip through at apply time.
    scope.end(shop)
    early = agent_change.propose(shop, {"reason": "y", "files": [{"path": "features/payments/more.py", "content": ""}]},
                                 policy)
    scope.start(shop, "refunds", ALLOW)
    assert agent_change.apply(shop, early["id"], lambda: True, show=lambda line: None)["codes"] == [scope.CODE]
    assert not (shop / "features/payments/more.py").exists()


# The memory


def test_an_agent_proposes_a_decision_and_the_operator_applies_it(shop, monkeypatch):
    monkeypatch.setattr("vector2.devtools.mcp.runner.run_isolated_tests", lambda root: {"status": "passed"})
    scope.start(shop, "refunds", ALLOW)
    made = agent_change.propose(shop, {
        "reason": "why", "files": [{"path": "features/orders/tax.py", "content": "RATE = 19\n"}],
        "decision": {"title": "One tax rate", "why": "The law.", "about": ["features.orders.tax.RATE"]},
    }, Policy(level="write"))
    assert made["decision"] == "ALLOW" and not (shop / "docs").exists()
    done = agent_change.apply(shop, made["id"], lambda: True, show=lambda line: None)
    assert done["decision"] == "ALLOW", done
    text = (shop / "docs/decisions/0001-one-tax-rate.md").read_text()
    assert "The law." in text and "features.orders.tax.RATE" in text
    # The operator approved the file, so the task does not call it a stray change.
    assert scope.changed_outside(shop) == []


def test_a_decision_about_nothing_tells_the_agent_why(shop):
    _, (result,) = session(shop, ["--level", "write"], [("propose_change", {
        "reason": "x", "decision": {"title": "x", "why": "y", "about": ["features.orders.unit.nothing"]}})])
    assert "There is no features.orders.unit.nothing" in answer(result)["message"]


# Projects that were set up before


def test_the_state_of_an_older_guard_still_loads(shop):
    guard_store.audit(shop, "pre", "project_map", "ALLOW", [])
    assert guard_store.activity(shop)[-1]["action"] == "project_map"
    guard_store.audit(shop, "pre", "find_code", "ALLOW", [])
    assert [event["action"] for event in guard_store.activity(shop)] == ["project_map", "find_code"]


@pytest.mark.parametrize("newline", ("\n", "\r\n"))
def test_setup_renews_the_old_instructions_and_keeps_the_rest(newline):
    old = f"# Mine\n\n{_OLD_BLOCKS[0]}\n\nMore of mine.\n".replace("\n", newline)
    new = _instructions(old)
    assert "find_code" in new and new.startswith("# Mine") and new.endswith(f"More of mine.{newline}")
    assert ("\r\n" in new) == (newline == "\r\n") and _instructions(new) == new
    with pytest.raises(ValueError):
        _instructions(old.replace("project inspection", "my own words"))
