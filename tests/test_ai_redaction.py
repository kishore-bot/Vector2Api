"""Redaction in the model gateway: placeholders out, originals back in the same request only.

Fake providers record what would leave the process. No test calls a real provider.
"""

import logging
from hashlib import sha256
from types import SimpleNamespace

import pytest
from test_ai_gateway import ALICE, identity
from test_ai_ledger import migrate
from vector2.ai import settings as ai_settings
from vector2.ai.gateway import (
    AI,
    Delta,
    Llm,
    Message,
    Reply,
    StreamEnd,
    ToolCall,
    ToolDef,
    Turn,
)
from vector2.ai.ledger import Ledger, Quota, Usage
from vector2.ai.redact import Privacy, Redaction
from vector2.config.secret import Secret
from vector2.config.settings import Config
from vector2.core.errors import Invalid, StartupError, Unavailable
from vector2.data.db import open_db

KEY = Secret("k" * 40)
PRIVACY = Privacy(kinds=("email", "phone"), literals=lambda: ("Project Atlas",), key=KEY)
EMAIL = "ann.lee@example.com"
PHONE = "+44 20 7946 0958"


class Recorder:
    """Records every outgoing message and answers with the text it was given."""

    name = "fake"

    def __init__(self, answer="", chunks=None):
        self.sent, self.embedded, self.keys = [], [], []
        self.answer, self.chunks = answer, chunks

    async def chat(self, model, messages, limit, key):
        self.sent.append(tuple(messages))
        return Reply(self.answer, Usage(input=1, output=1))

    async def embed(self, model, texts, key):
        self.embedded.append(tuple(texts))
        return Reply([[0.0, 1.0] for _ in texts], Usage(input=1))

    async def stream(self, model, messages, limit, key):
        self.sent.append(tuple(messages))
        for chunk in self.chunks:
            yield Delta(chunk)
        yield StreamEnd(Usage(input=1, output=1))

    async def propose(self, model, messages, tools, limit, key):
        self.sent.append(tuple(messages))
        call = ToolCall("call-1", "send_mail", '{"to": "' + self.answer + '"}')
        return Reply(Turn(self.answer, (call,)), Usage(input=1, output=1))


def llm(provider, max_input=4096):
    return Llm(provider, "test-model", max_input=max_input, max_output=64, input_price=1, output_price=1)


def placeholder(kind_value: str, tenant="blue") -> str:
    """The placeholder the gateway makes for a value. Tests compute it, so they can check the output."""
    return Redaction(tenant=tenant, privacy=PRIVACY, literals=("Project Atlas",)).redact(kind_value)


def test_redaction_replaces_emails_phones_and_literals_and_restores_them():
    redaction = Redaction(tenant="blue", privacy=PRIVACY, literals=("Project Atlas",))
    text = redaction.redact(f"Write to {EMAIL} or call {PHONE} about Project Atlas.")
    assert EMAIL not in text and PHONE not in text and "Project Atlas" not in text
    assert redaction.restore(text) == f"Write to {EMAIL} or call {PHONE} about Project Atlas."


def test_placeholders_are_deterministic_per_value_and_differ_between_tenants():
    one = Redaction(tenant="blue", privacy=PRIVACY).redact(f"{EMAIL} and again {EMAIL}")
    two = Redaction(tenant="blue", privacy=PRIVACY).redact(f"{EMAIL} and again {EMAIL}")
    other = Redaction(tenant="green", privacy=PRIVACY).redact(EMAIL)
    assert one == two
    assert one.count("[EMAIL_") == 2 and one.split()[0] == one.split()[-1]
    assert other != one.split()[0]


def test_a_document_redacts_the_same_whatever_comes_before_it():
    # Provider prefix caches need the same bytes for the same document, whatever the question says.
    document = f"Contact {EMAIL}."
    first = Redaction(tenant="blue", privacy=PRIVACY)
    first.redact(f"Question with {PHONE}")
    assert first.redact(document) == Redaction(tenant="blue", privacy=PRIVACY).redact(document)


def test_text_typed_as_a_placeholder_comes_back_as_typed():
    fake = placeholder(EMAIL)
    redaction = Redaction(tenant="blue", privacy=PRIVACY)
    sent = redaction.redact(f"My note says {fake} literally")
    assert fake not in sent
    assert redaction.restore(sent) == f"My note says {fake} literally"


def test_restore_is_one_pass_and_never_inserts_a_second_placeholder():
    redaction = Redaction(tenant="blue", privacy=PRIVACY)
    typed = placeholder(EMAIL)
    redaction.redact(EMAIL)
    sent = redaction.redact(f"{typed} and {EMAIL}")
    # The literal placeholder text the user typed is restored to itself, not to the real address.
    assert redaction.restore(sent) == f"{typed} and {EMAIL}"


def test_restore_leaves_unknown_placeholders_alone_and_escapes_for_json():
    original = 'quote " and slash \\'
    redaction = Redaction(tenant="blue", privacy=PRIVACY, literals=[original])
    token = redaction.redact(original)
    assert redaction.restore(f"invented [EMAIL_{'0' * 16}] stays") == f"invented [EMAIL_{'0' * 16}] stays"
    assert redaction.restore('{"text": "' + token + '"}', json_text=True) == \
        '{"text": "quote \\" and slash \\\\"}'
    assert redaction.restore(token) == original


@pytest.mark.parametrize("split", range(1, 41))
def test_placeholder_split_across_stream_chunks_is_restored(split):
    redaction = Redaction(tenant="blue", privacy=PRIVACY)
    token = redaction.redact(EMAIL)
    text = f"A {token} B {token}."
    cut = [text[:split], text[split:]]
    restorer = redaction.stream()
    out = "".join(restorer.push(chunk) for chunk in cut) + restorer.end()
    assert out == f"A {EMAIL} B {EMAIL}."


def test_stream_holds_back_only_while_a_placeholder_could_still_complete():
    restorer = Redaction(tenant="blue", privacy=PRIVACY).stream()
    assert restorer.push("plain [note") == "plain "
    assert restorer.end() == "[note"


def test_privacy_rejects_unknown_kinds_and_bad_literals():
    with pytest.raises(ValueError):
        Privacy(kinds=("name",))
    with pytest.raises(Invalid):
        Redaction(tenant="blue", privacy=PRIVACY, literals=["x" * 201])
    with pytest.raises(Invalid):
        Redaction(tenant="blue", privacy=PRIVACY, literals=[""] * 1)


async def test_gateway_sends_redacted_text_and_restores_the_reply(database, caplog):
    caplog.set_level(logging.DEBUG)
    provider = Recorder(answer="")
    async with open_db(Config({"database": database}).database) as db:
        await migrate(db)
        ai = AI(Ledger(db), tenant=Quota(), user=Quota(), privacy=PRIVACY)
        provider.answer = f"Reply to {placeholder(EMAIL)} about the Project Atlas call"
        chosen = llm(provider)
        reply = await identity(ALICE, lambda: ai.complete(
            chosen, (Message("system", "Be brief."), Message("user", f"Mail {EMAIL}, {PHONE}")), key="chat-1",
            feature="support.reply"))
    sent = provider.sent[0]
    assert EMAIL not in str(sent) and PHONE not in str(sent) and "Project Atlas" not in str(sent)
    assert reply.value == f"Reply to {EMAIL} about the Project Atlas call"
    assert sent[0].text == "Be brief."
    assert EMAIL not in caplog.text and PHONE not in caplog.text


async def test_gateway_stream_restores_across_chunks_and_tool_arguments_stay_placeholders(database):
    token = placeholder(EMAIL)
    provider = Recorder(chunks=[f"Hi {token[:9]}", token[9:], " bye"])
    async with open_db(Config({"database": database}).database) as db:
        await migrate(db)
        ai = AI(Ledger(db), tenant=Quota(), user=Quota(), privacy=PRIVACY)
        chosen = llm(provider)

        async def collect():
            return [piece async for piece in ai.stream(chosen, (Message("user", f"x {EMAIL}"),), key="s-1")]

        pieces = await identity(ALICE, collect)
        assert "".join(pieces) == f"Hi {EMAIL} bye"
        provider.answer = token
        turn = await identity(ALICE, lambda: ai.propose(
            chosen, (Message("user", f"mail {EMAIL}"),), (ToolDef("send_mail", "Send", {"type": "object"}),),
            key="p-1"))
    assert turn.value.text == EMAIL
    assert turn.value.calls[0].arguments == '{"to": "' + token + '"}'


async def test_embeddings_are_redacted_before_they_leave(database):
    provider = Recorder()
    async with open_db(Config({"database": database}).database) as db:
        await migrate(db)
        ai = AI(Ledger(db), tenant=Quota(), user=Quota(), privacy=PRIVACY)
        await identity(ALICE, lambda: ai.embed(llm(provider), [f"doc {EMAIL}", "plain"], key="e-1"))
    assert provider.embedded[0][0] == f"doc {placeholder(EMAIL)}" and provider.embedded[0][1] == "plain"


async def test_default_privacy_changes_nothing(database):
    provider = Recorder(answer=f"keeps {EMAIL}")
    async with open_db(Config({"database": database}).database) as db:
        await migrate(db)
        ai = AI(Ledger(db), tenant=Quota(), user=Quota())
        reply = await identity(ALICE, lambda: ai.complete(llm(provider), (Message("user", EMAIL),), key="d-1"))
    assert provider.sent[0][0].text == EMAIL and reply.value == f"keeps {EMAIL}"


async def test_a_failing_literal_hook_refuses_the_call_and_never_sends_the_text(database):
    def broken():
        raise RuntimeError("the app's rule store is down")

    provider = Recorder(answer="unused")
    async with open_db(Config({"database": database}).database) as db:
        await migrate(db)
        ai = AI(Ledger(db), tenant=Quota(), user=Quota(), privacy=Privacy(literals=broken))
        with pytest.raises(Unavailable):
            await identity(ALICE, lambda: ai.complete(llm(provider), (Message("user", "secret"),), key="h-1"))
    assert provider.sent == []


async def test_redacted_estimate_covers_a_placeholder_longer_than_its_value(database):
    provider = Recorder(answer="ok")
    async with open_db(Config({"database": database}).database) as db:
        await migrate(db)
        ai = AI(Ledger(db), tenant=Quota(), user=Quota(), privacy=PRIVACY)
        # "a@b.co" alone fits max_input 60, but its placeholder (24 bytes) does not. The check uses the larger size.
        tight = llm(provider, max_input=60)
        with pytest.raises(Invalid):
            await identity(ALICE, lambda: ai.complete(tight, (Message("user", "a@b.co"),), key="t-1"))
        assert provider.sent == []


def test_placeholders_are_keyed_not_a_plain_hash_a_provider_could_guess():
    # Without the key, an attacker who knows the tenant and the scheme can test phone numbers by hash.
    guessed = "[PHONE_" + sha256(f"blue\0PHONE\0{PHONE}".encode()).hexdigest()[:16] + "]"
    assert placeholder(PHONE) != guessed
    assert Redaction(tenant="blue", privacy=PRIVACY).redact(PHONE) == Redaction(tenant="blue", privacy=PRIVACY).redact(PHONE)


def test_a_different_key_gives_different_placeholders():
    other = Privacy(kinds=("email", "phone"), key=Secret("j" * 40))
    assert Redaction(tenant="blue", privacy=other).redact(EMAIL) != placeholder(EMAIL)


def test_the_key_never_shows_in_repr_and_short_keys_are_refused():
    assert "k" * 40 not in repr(PRIVACY) and "k" * 40 not in repr(KEY)
    with pytest.raises(ValueError):
        Privacy(kinds=("email",), key=Secret("short"))


def test_tenant_redaction_without_a_key_is_refused():
    with pytest.raises(Invalid):
        Redaction(tenant="blue", privacy=Privacy(kinds=("email",)))


def test_startup_names_the_secret_to_set_when_redaction_has_no_key():
    found = SimpleNamespace(redact=["email"], redact_key=None)
    with pytest.raises(StartupError, match="vector secrets set ai.redact_key --flavor dev"):
        ai_settings._redact_key_required(found, "dev")
    ai_settings._redact_key_required(SimpleNamespace(redact=None, redact_key=None), "dev")


def test_a_hide_list_hook_without_a_key_is_refused_when_the_gateway_is_built():
    found = SimpleNamespace(redact=None, redact_key=None)
    with pytest.raises(StartupError, match="ai.redact_key"):
        ai_settings.gateway(found, None, (None, None), literals=lambda: ["Project X"])
