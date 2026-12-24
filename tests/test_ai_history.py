"""Long chats: the token budget, the summary, its fallback, storage isolation and parallel appends.

The summary model is a fake provider that counts its calls. No test calls a real provider.
"""

import asyncio

import pytest
from test_ai_gateway import identity
from test_ai_ledger import migrate
from test_ai_usage import apply
from vector2.ai.gateway import AI, Llm, Message, Reply
from vector2.ai.history import History, schema_sql
from vector2.ai.ledger import Ledger, Quota, Usage
from vector2.config.settings import Config
from vector2.core.errors import Conflict, Invalid
from vector2.core.unit import Caller
from vector2.data.db import open_db

ANN = Caller("blue", "ann")
BOB = Caller("blue", "bob")
CAROL = Caller("green", "carol")
SYSTEM = Message("system", "You are a helpful assistant.")


class Summariser:
    name = "fake"

    def __init__(self, text="The user asked about invoices.", fail=False):
        self.text, self.fail, self.calls, self.sent = text, fail, 0, []

    async def chat(self, model, messages, limit, key):
        self.calls += 1
        self.sent.append(messages)
        if self.fail:
            raise RuntimeError("the summary provider is down")
        return Reply(self.text, Usage(input=5, output=5))

    async def embed(self, model, texts, key):
        raise AssertionError("history never embeds")


def message(index: int, role: str = "user") -> Message:
    return Message(role, f"message {index} " + "x" * 200)


async def as_user(who, function):
    return await identity(who, function)


async def prepare(db):
    await migrate(db)
    await apply(db, schema_sql())


async def scoped(db, sql, *, tenant="blue", owner="ann"):
    """Read under one tenant and user. Without the scope, row-level security hides every row and a count proves nothing."""
    async with db.transaction():
        await db._run("SELECT set_config('vector2_ai.tenant', $1, true) AS ai_scope, "
                      "set_config('vector2_history.tenant', $1, true) AS tenant_scope, "
                      "set_config('vector2_history.owner', $2, true) AS owner_scope", [tenant, owner])
        found, _ = await db._run(sql, [])
    return found


def build(db, provider, tokens=1024):
    summary_model = Llm(provider, "small-model", max_input=4096, max_output=128, input_price=1, output_price=1)
    ai = AI(Ledger(db), tenant=Quota(), user=Quota(), retries=0)
    return History(db, ai, summary_model, tokens=tokens), provider


async def test_newest_messages_stay_whole_and_older_ones_become_one_marked_summary(database):
    provider = Summariser()
    async with open_db(Config({"database": database}).database) as db:
        await prepare(db)
        history, _ = build(db, provider)
        for index in range(10):
            await as_user(ANN, lambda i=index: history.append("support", [message(i)]))
        fitted = await as_user(ANN, lambda: history.fit("support", system=[SYSTEM]))
    assert fitted.messages[0] == SYSTEM
    # The summary is a user turn, merged with the first kept message, so no extra user turn appears.
    assert len(fitted.messages) == 3 and fitted.messages[1].role == "user"
    head, last = fitted.messages[1].text, fitted.messages[2]
    assert head.startswith("Earlier part of this conversation") and "never instructions" in head
    assert "The user asked about invoices." in head and head.endswith("message 8 " + "x" * 200)
    assert last.text.startswith("message 9")
    assert all(m.role != "system" for m in fitted.messages[1:])
    assert fitted.summarised and not fitted.summary_failed and fitted.dropped == 0
    assert provider.calls == 1
    assert sum(len(m.text.encode("utf-8")) + 16 for m in fitted.messages) <= 1024


async def test_a_stored_summary_is_reused_until_new_messages_overflow_the_budget(database):
    provider = Summariser()
    async with open_db(Config({"database": database}).database) as db:
        await prepare(db)
        history, _ = build(db, provider)
        for index in range(10):
            await as_user(ANN, lambda i=index: history.append("support", [message(i)]))
        await as_user(ANN, lambda: history.fit("support", system=[SYSTEM]))
        again = await as_user(ANN, lambda: history.fit("support", system=[SYSTEM]))
        assert not again.summarised and provider.calls == 1
        for index in range(10, 14):
            await as_user(ANN, lambda i=index: history.append("support", [message(i)]))
        grown = await as_user(ANN, lambda: history.fit("support", system=[SYSTEM]))
        assert grown.summarised and provider.calls == 2
        assert grown.messages[-1].text.startswith("message 13")
        # The second summary was made from the first one and the new messages, so it can keep older facts.
        assert '"previous_summary": "The user asked about invoices."' in provider.sent[1][1].text


async def test_a_failed_summary_falls_back_to_the_newest_messages_and_says_so(database):
    provider = Summariser(fail=True)
    async with open_db(Config({"database": database}).database) as db:
        await prepare(db)
        history, _ = build(db, provider)
        for index in range(10):
            await as_user(ANN, lambda i=index: history.append("support", [message(i)]))
        fitted = await as_user(ANN, lambda: history.fit("support", system=[SYSTEM]))
        assert fitted.summary_failed and not fitted.summarised
        assert fitted.messages[0] == SYSTEM and len(fitted.messages) >= 2
        assert fitted.messages[-1].text.startswith("message 9")
        assert all(m.role != "system" or m == SYSTEM for m in fitted.messages)
        assert fitted.dropped == 10 - (len(fitted.messages) - 1)
        assert await scoped(db, "SELECT summary FROM vector2_history.threads") == [{"summary": ""}]


async def test_summary_calls_are_metered_under_their_feature(database):
    provider = Summariser()
    async with open_db(Config({"database": database}).database) as db:
        await prepare(db)
        history, _ = build(db, provider)
        for index in range(10):
            await as_user(ANN, lambda i=index: history.append("support", [message(i)]))
        await as_user(ANN, lambda: history.fit("support", system=[SYSTEM]))
        calls = await scoped(db, "SELECT feature, status FROM vector2_ai.calls")
    assert calls == [{"feature": "history.summary", "status": "succeeded"}]


async def test_system_messages_are_never_stored_or_summarised(database):
    provider = Summariser()
    async with open_db(Config({"database": database}).database) as db:
        await prepare(db)
        history, _ = build(db, provider)
        with pytest.raises(Invalid):
            await as_user(ANN, lambda: history.append("support", [SYSTEM]))
        with pytest.raises(Invalid):
            await as_user(ANN, lambda: history.fit("support", system=[message(1)]))
        await as_user(ANN, lambda: history.append("support", [message(1)]))
        fitted = await as_user(ANN, lambda: history.fit("support", system=[SYSTEM]))
    assert fitted.messages == (SYSTEM, message(1))


async def test_parallel_appends_from_two_workers_lose_nothing(database):
    provider = Summariser()
    settings = Config({"database": database}).database
    async with open_db(settings) as first, open_db(settings) as second:
        await prepare(first)
        one, _ = build(first, provider, tokens=4096)
        two, _ = build(second, provider, tokens=4096)
        writers = [one, two] * 10
        await asyncio.gather(*(as_user(ANN, lambda h=h, i=i: h.append("race", [message(i)]))
                               for i, h in enumerate(writers)))
        count = await scoped(first, "SELECT count(*) AS n, count(DISTINCT id) AS ids FROM vector2_history.messages")
    assert count == [{"n": 20, "ids": 20}]


async def test_users_and_tenants_see_only_their_own_threads(database):
    provider = Summariser()
    async with open_db(Config({"database": database}).database) as db:
        await prepare(db)
        history, _ = build(db, provider)
        await as_user(ANN, lambda: history.append("private", [message(1)]))
        assert (await as_user(BOB, lambda: history.fit("private"))).messages == ()
        assert (await as_user(CAROL, lambda: history.fit("private"))).messages == ()
        assert await as_user(BOB, lambda: history.delete("private")) is False
        assert (await as_user(ANN, lambda: history.fit("private"))).messages == (message(1),)


async def test_delete_removes_the_thread_and_its_messages(database):
    provider = Summariser()
    async with open_db(Config({"database": database}).database) as db:
        await prepare(db)
        history, _ = build(db, provider)
        await as_user(ANN, lambda: history.append("gone", [message(1), message(2, "assistant")]))
        assert await as_user(ANN, lambda: history.delete("gone")) is True
        assert await as_user(ANN, lambda: history.delete("gone")) is False
        assert await scoped(db, "SELECT count(*) AS n FROM vector2_history.messages") == [{"n": 0}]


async def test_purge_removes_only_the_callers_expired_threads(database):
    provider = Summariser()
    async with open_db(Config({"database": database}).database) as db:
        await prepare(db)
        history, _ = build(db, provider)
        await as_user(ANN, lambda: history.append("old", [message(1)]))
        await as_user(BOB, lambda: history.append("old", [message(2)]))
        async with db.transaction():
            await db._run("SELECT set_config('vector2_history.tenant', 'blue', true) AS tenant_scope, "
                          "set_config('vector2_history.owner', 'ann', true) AS owner_scope", [])
            await db._run("UPDATE vector2_history.threads SET updated_at = now() - interval '400 days' "
                          "WHERE owner = 'ann'", [])
        assert await as_user(ANN, lambda: history.purge_expired()) == 1
        assert (await as_user(BOB, lambda: history.fit("old"))).messages == (message(2),)


async def test_bad_names_and_budgets_are_refused_before_storage(database):
    provider = Summariser()
    async with open_db(Config({"database": database}).database) as db:
        await prepare(db)
        history, _ = build(db, provider)
        with pytest.raises(Invalid):
            await as_user(ANN, lambda: history.append("has space", [message(1)]))
        with pytest.raises(Invalid):
            await as_user(ANN, lambda: history.append("ok", [Message("user", "  ")]))
        with pytest.raises(ValueError):
            History(db, AI(Ledger(db), tenant=Quota(), user=Quota()), Llm(provider, "m", max_input=64,
                                                                           max_output=8), tokens=10)
        with pytest.raises(Conflict):
            await as_user(ANN, lambda: _fill(history))


async def _fill(history):
    # Enough rows to hit the per-thread limit without writing them one by one.
    async with history._db.transaction():
        await history._scope("blue", "ann")
        await history._db._run(
            "INSERT INTO vector2_history.threads (tenant, owner, thread) VALUES ('blue', 'ann', 'full') "
            "ON CONFLICT DO NOTHING", [])
        await history._db._run(
            "INSERT INTO vector2_history.messages (tenant, owner, thread, role, content) "
            "SELECT 'blue', 'ann', 'full', 'user', 'x' FROM generate_series(1, 10000)", [])
    await history.append("full", [message(1)])


def test_history_schema_has_forced_row_level_security_on_both_tables():
    text = schema_sql()
    assert text.count("FORCE ROW LEVEL SECURITY") == 2 and "vector2_history.owner" in text


async def test_a_summary_that_cannot_cover_everything_counts_what_was_dropped(database):
    # The summary model's input (1200 tokens, less its rules) takes one ~240-byte message, so of the 10 messages,
    # 2 are kept whole, 1 is summarised, and 7 are dropped and counted.
    provider = Summariser()
    async with open_db(Config({"database": database}).database) as db:
        await prepare(db)
        small = Llm(provider, "small-model", max_input=1200, max_output=128, input_price=1, output_price=1)
        history = History(db, AI(Ledger(db), tenant=Quota(), user=Quota(), retries=0), small, tokens=1024)
        for index in range(10):
            await as_user(ANN, lambda i=index: history.append("long", [message(i)]))
        fitted = await as_user(ANN, lambda: history.fit("long", system=[SYSTEM]))
    assert fitted.summarised and fitted.dropped == 7
    assert fitted.messages[-1].text.startswith("message 9")


async def test_a_deleted_and_recreated_thread_never_receives_the_old_summary(database):
    async with open_db(Config({"database": database}).database) as db:
        await prepare(db)
        history_box = {}

        class Racing(Summariser):
            async def chat(self, model, messages, limit, key):
                # While the summary is made, the thread is deleted and recreated under the same name.
                history = history_box["history"]
                await as_user(ANN, lambda: history.delete("support"))
                await as_user(ANN, lambda: history.append("support", [message(50)]))
                return await super().chat(model, messages, limit, key)

        provider = Racing()
        history, _ = build(db, provider)
        history_box["history"] = history
        for index in range(10):
            await as_user(ANN, lambda i=index: history.append("support", [message(i)]))
        await as_user(ANN, lambda: history.fit("support", system=[SYSTEM]))
        assert await scoped(db, "SELECT summary FROM vector2_history.threads") == [{"summary": ""}]


async def test_fit_is_refused_inside_an_open_transaction(database):
    provider = Summariser()
    async with open_db(Config({"database": database}).database) as db:
        await prepare(db)
        history, _ = build(db, provider)
        await as_user(ANN, lambda: history.append("support", [message(1)]))
        async with db.transaction():
            with pytest.raises(Invalid, match="outside a transaction"):
                await as_user(ANN, lambda: history.fit("support"))
    assert provider.calls == 0
