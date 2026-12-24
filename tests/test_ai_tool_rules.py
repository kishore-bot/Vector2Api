"""Named tool argument rules, with a fake planner and the app's real approval route."""

import json

import pytest

from test_ai_agent_route import (
    EFFECTS,
    AgentAnswer,
    Orders,
    app_for,
    final,
    prepare,
    propose,
)
from test_ai_approvals import setup_env
from test_ai_decorators import request_json
from vector2 import Forbidden, StartupError, unit
from vector2.ai.agent_decl import Agent, ApprovalRequired, Step
from vector2.ai.agent_route import Only, agent_route
from vector2.ai.agent_units import agent_units


async def test_rule_checks_named_string_arguments_and_requires_exact_review():
    async def planner(observations):
        if observations:
            return Step(answer="Done.")
        return Step(tool="notes.send", arguments=arguments)

    effects = []

    async def invoke(name, args):
        effects.append(args)
        return "Sent."

    agent = Agent(
        planner,
        name="notes",
        tools=["notes.send"],
        rules=[Only("notes.send", category="support", **{"body.to": r".+@example\.com"})],
    )
    arguments = {"category": "support", "body": {"to": "desk@example.com"}}
    assert (await agent.run(invoke=invoke)).answer == "Done."
    assert effects == [arguments]

    for body in ({}, {"to": 42}, {"to": "desk@example.com.org"}, {"to": "x" * 4097}):
        arguments = {"category": "support", "body": body}
        with pytest.raises(ApprovalRequired):
            await agent.run(invoke=invoke)
    assert len(effects) == 1

    async def reject(name, args):
        return False

    with pytest.raises(Forbidden, match="rejected"):
        await agent.run(invoke=invoke, review=reject)
    assert len(effects) == 1

    async def approve(name, args):
        args["body"]["to"] = "edited@example.com"
        return True

    arguments = {"category": "support", "body": {"to": "desk@example.org"}}
    assert (await agent.run(invoke=invoke, review=approve)).answer == "Done."
    assert effects[-1] == arguments


@pytest.mark.parametrize("pattern", [r"(", r"(a+)+", r"\1", "a+a+", "[a-", "x" * 257])
def test_unbounded_or_malformed_patterns_fail_at_declaration(pattern):
    with pytest.raises(StartupError):
        Only("notes.send", to=pattern)


def test_only_checks_that_each_rule_names_a_distinct_declared_tool():
    for rules in ([Only("other.send", to="a")], [Only("notes.send", to="a")] * 2):
        with pytest.raises(StartupError, match="Only"):
            agent_route(tools=["notes.send"], rules=rules, allow="notes:run", instruct="Run.")


@unit
class RuleDesk:
    @agent_route(
        tools=["orders.refund"],
        rules=[Only("orders.refund", query_order=r"o-[0-9]+")],
        instruct="Process a refund for an order.",
        allow="desk:run",
    )
    async def help(self, task: str) -> AgentAnswer:
        """Process one refund."""


RuleRuns = agent_units(
    RuleDesk.help, approver="agent:approve", audit="agent:audit",
    name="RuleRuns", path="/rule-runs",
)


@pytest.mark.parametrize("order, waits", [("o-2", False), ("special-2", True)])
async def test_agent_route_default_denial_and_one_use_human_override(
    order, waits, database, tls, tmp_path, monkeypatch
):
    setup_env(monkeypatch, tmp_path)
    EFFECTS.clear()
    arguments = {"query_order": order, "query_amount": 5}
    await prepare(database, [propose("orders.refund", json.dumps(arguments)), final("Recorded.")])
    app = app_for(database, Orders, RuleDesk, RuleRuns)

    async with app.serve("127.0.0.1", 0, **tls.files) as server:
        port = server.port
        status, body = await request_json(
            tls, port, "/rule-desk/help", {"task": "Record the refund."}, token="ana"
        )
        assert status == 200, body
        answer = json.loads(body)
        if waits:
            assert answer["status"] == "waiting"
            assert json.loads(answer["waiting"][0]["arguments"]) == arguments
            assert EFFECTS == []
            run = answer["run"]
            status, body = await request_json(
                tls, port, f"/rule-runs/{run}/approve?step=1", None, token="rev"
            )
            assert status == 200, body
            status, body = await request_json(
                tls, port, f"/rule-runs/{run}/continue", None, token="ana"
            )
            assert status == 200, body
            assert json.loads(body)["status"] == "done"
            status, _ = await request_json(
                tls, port, f"/rule-runs/{run}/continue", None, token="ana"
            )
            assert status == 409
        else:
            assert answer["status"] == "done"
    assert EFFECTS == [(order, 5)]
