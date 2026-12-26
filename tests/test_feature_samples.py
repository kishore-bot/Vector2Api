"""Every block of docs/dev/features.md is checked.

`<!-- sample: name -->` marks a Python block, `<!-- calls: name -->` the calls that follow it, and
`<!-- config: name ... -->` the `vector.toml` of those samples. Each app sample is loaded as
`app.py` of its own folder, next to its `vector.toml`, and its calls go over HTTP/3."""

import argparse
import asyncio
import hashlib
import hmac
import json
import re
import shlex
import subprocess
import sys
import types
from dataclasses import dataclass
from pathlib import Path

import pytest

import vector2
from vector2 import App
from vector2.cli.main import main
from vector2.config.vault import Vault
from vector2.data import audit, tenant
from vector2.data.db import open_db
from vector2.data.migrate.catalog import JOB_DDL, KEYS_TABLE
from vector2.data.model import Model
from vector2.payments import PaymentReceipt
from vector2.testing import TestApp
from vector2.userdata import plan

ROOT = Path(__file__).parent.parent
PAGE = ROOT / "docs/dev/features.md"
TEXT = PAGE.read_text(encoding="utf-8")
BLOCKS = re.findall(r"^(?:<!-- (\w+): ([\w ]+) -->\n)?```(\w*)\n(.*?)^```$", TEXT, re.M | re.S)

SAMPLES = {name: code for kind, name, language, code in BLOCKS if kind == "sample"}
CALLS = {name: code for kind, name, language, code in BLOCKS if kind == "calls"}
CONFIGS = [(names.split(), code) for kind, names, language, code in BLOCKS if kind == "config"]

# Samples that run as a script: their own `assert`s are the check.
SCRIPTS = ("flows", "scopes", "cloudevents", "jsonrpc")
# Run by pytest, as the reader would.
PYTEST = ("testing",)
# Only built, not called: what they call is outside this machine.
BUILD_ONLY = {
    "rag": "needs a model provider",
    "connect": "needs a remote MCP server",
}
# Settings blocks that belong to no sample of their own: each is added to the settings of this sample,
# and the app is built with them.
SETTINGS_ONLY = {"routes": "wiring", "cloud": "files", "dav": "files", "web": "wiring", "protocols": "wiring"}
GITHUB_SECRET = "0123456789abcdef0123456789abcdef"
SECRETS = {
    "webhooks": (("github.secret", GITHUB_SECRET),),
    "rag": (("ai.api_key", "fake-key"), ("ai.embedding_api_key", "fake-key")),
    "wiring": (("metrics.token", "0123456789abcdef0123456789abcdef"),),
}


def config_of(name: str) -> str:
    return "".join(code for names, code in CONFIGS if name in names)


def test_the_page_names_every_secret_that_a_sample_needs():
    for name, secrets in SECRETS.items():
        for secret, _ in secrets:
            assert secret in TEXT, f"{name}: {secret}"


def test_every_block_is_checked():
    python = [name for kind, name, language, _ in BLOCKS if language == "python"]
    assert all(kind == "sample" for kind, _, language, _ in BLOCKS if language == "python")
    assert len(python) == len(set(python)) == len(SAMPLES)
    for name, code in SAMPLES.items():
        lines = [line for line in code.splitlines() if line.strip()]
        assert 5 <= len(lines) <= 25, f"{name}: {len(lines)} lines"
        compile(code, name, "exec")
        assert name in CALLS or name in SCRIPTS or name in PYTEST or name in BUILD_ONLY, f"{name} has no check"
    assert set(CALLS) <= set(SAMPLES)
    assert all(kind for kind, _, language, _ in BLOCKS if language in ("toml", "text"))
    for names, _ in CONFIGS:
        assert all(name in SAMPLES or name in SETTINGS_ONLY for name in names), names


@dataclass
class Loaded:
    module: types.ModuleType
    folder: Path

    @property
    def app(self) -> App:
        return self.module.app

    def models(self) -> list[type]:
        return [value for value in vars(self.module).values()
                if isinstance(value, type) and issubclass(value, Model) and value.__module__ == self.module.__name__]


# These run on the PostgreSQL of the test run.
POSTGRES = ("native", "jobs", "events", "payments", "ogc")


@pytest.fixture
def database_of(request):
    """Asked for here, outside the event loop: the fixture starts its own."""
    name = request.node.callspec.params["name"]
    return request.getfixturevalue("database") if name in POSTGRES else None


@pytest.fixture
def load(tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)        # SQLite names are relative to it
    loaded = []
    # All tests share one process. The tables of a sample must not reach the tests after it, and
    # the models of other tests must not reach the sample that exports a person's data.
    monkeypatch.setattr(tenant, "_tables", dict(tenant._tables))
    plan_of = plan.plan_of
    monkeypatch.setattr(plan, "plan_of", lambda models: plan_of([m for m in models if m.__module__ in loaded]))

    def make(name: str, extra: str = "") -> Loaded:
        settings = config_of(name) + extra
        (tmp_path / "vector.toml").write_text(settings, encoding="utf-8")
        module = types.ModuleType(f"feature_{name}_{len(loaded)}")
        module.__file__ = str(tmp_path / "app.py")
        sys.modules[module.__name__] = module
        loaded.append(module.__name__)
        vault = Vault(tmp_path, "dev")      # secrets stand in the vault, never on the page
        vault.init()
        for secret, value in SECRETS.get(name, ()):
            vault.set(secret, value)
        exec(compile(SAMPLES[name], f"features.md {name}", "exec"), module.__dict__)  # noqa: S102
        return Loaded(module, tmp_path)

    yield make
    for name in loaded:
        sys.modules.pop(name, None)


async def prepare(sample: Loaded, name: str, database: dict | None) -> App:
    """The tables of the sample, and the settings that only a real run can have."""
    app = sample.app
    if database:
        units, options = app._recipe      # the same app, on the PostgreSQL of this run
        app = App(*units, **{**options, "config": {"database": database}})
    settings = app._config.database
    models = sample.models()
    if name == "webhooks":
        from vector2.webhooks import MODELS

        models = [*models, *MODELS]
    if name == "login":
        from vector2.login.stored import MODELS

        models = [*models, *MODELS]
    if name == "payments":
        models = [*models, PaymentReceipt, audit.AuditRow]
    if models:
        async with open_db(settings) as db:
            if name in ("jobs", "events"):
                for statement in (KEYS_TABLE, *JOB_DDL):
                    await db._run(statement, [])
            await db.create_tables(*models)
    return app


CALL = re.compile(r"^(GET|POST|PATCH|PUT|DELETE) +(\S+)(.*?) +-> +(\d{3}) *(.*)$")


def matches(found: object, expected: object) -> bool:
    if expected == "...":
        return True
    if isinstance(expected, dict):
        return isinstance(found, dict) and found.keys() == expected.keys() and all(
            matches(found[key], value) for key, value in expected.items())
    if isinstance(expected, list):
        return isinstance(found, list) and len(found) == len(expected) and all(map(matches, found, expected))
    return type(found) is type(expected) and found == expected


def parts(options: str) -> dict[str, str]:
    """`token=ann body={...}` as names and values. A value ends where the next name starts."""
    found = re.split(r"(?:^| )(token|body|text|sign)=", options.strip())
    return dict(zip(found[1::2], (value.strip() for value in found[2::2]), strict=True))


async def send(client: TestApp, line: str, seen: dict) -> None:
    method, path, options, status, expected = CALL.match(line).groups()
    given, headers, body = parts(options), [], b""
    if "body" in given:
        body = given["body"].encode()
        headers.append(("content-type", "application/json"))
    if "text" in given:
        body = json.loads(given["text"]).encode()
    if token := given.get("token"):
        token = seen[token[1:]] if token.startswith("$") else token
        headers.append(("authorization", f"Bearer {token}"))
    if given.get("sign") == "github":
        digest = hmac.new(GITHUB_SECRET.encode(), body, hashlib.sha256).hexdigest()
        headers += [("x-hub-signature-256", f"sha256={digest}"), ("x-github-delivery", "d-1")]
    reply = await client.request(method, path, headers=headers, body=body)
    context = f"{line}: got {reply.status} {reply.body[:400]!r}"
    assert reply.status == int(status), context
    if expected.startswith("lines "):
        assert matches([json.loads(row) for row in reply.body.splitlines() if row], json.loads(expected[6:])), context
    elif expected.startswith("text "):
        assert reply.body.decode() == json.loads(expected[5:]), context
    elif expected:
        value = json.loads(expected)
        if value != "...":
            found = reply.json
            assert matches(found, value), context
            if isinstance(found, dict):
                seen.update(found)


LINUX = pytest.mark.skipif(sys.platform == "win32", reason="the samples use Linux parts: PostgreSQL and local files")


@LINUX
@pytest.mark.parametrize("name", sorted(CALLS))
async def test_the_calls_of_a_sample(name, load, database_of):
    sample = load(name)
    app = await prepare(sample, name, database_of)
    seen: dict = {}
    async with TestApp(app) as client:
        open_calls = []
        for line in CALLS[name].splitlines():
            if line.startswith("run_due_jobs"):
                count = int(line.split("->")[1])
                assert await client.run_due_jobs() == count, line
            elif " & " in line:       # stays open while the next call is made
                open_calls.append(asyncio.create_task(send(client, line.replace(" & ", " "), seen)))
                await asyncio.sleep(0.5)
            else:
                await send(client, line, seen)
        for call in open_calls:
            await call


@pytest.mark.parametrize("name", SCRIPTS)
def test_a_script_sample(name, load):
    load(name)


@LINUX
@pytest.mark.parametrize("name", PYTEST)
def test_a_test_sample_passes(name, tmp_path):
    (tmp_path / "test_sample.py").write_text(SAMPLES[name], encoding="utf-8")
    env = {"PYTHONPATH": str(Path(vector2.__file__).parent.parent), "PATH": "/usr/bin:/bin"}
    done = subprocess.run([sys.executable, "-m", "pytest", "-q", "-p", "no:cacheprovider", "test_sample.py"],
                          cwd=tmp_path, env=env, capture_output=True, text=True, timeout=120, check=False)
    assert done.returncode == 0 and "1 passed" in done.stdout, done.stdout + done.stderr


@pytest.mark.parametrize("name", sorted(BUILD_ONLY))
def test_a_sample_that_is_only_built(name, load):
    assert load(name).app._operations


@pytest.mark.parametrize("block", sorted(SETTINGS_ONLY))
def test_a_settings_block_is_accepted(block, load):
    """A settings block without a sample of its own starts the app of another one."""
    if block == "cloud":
        pytest.importorskip("boto3")
    if block == "dav" and sys.platform == "win32":
        pytest.skip("local files need Linux")
    name = SETTINGS_ONLY[block]
    assert load(name, config_of(block)).app._operations


class Parsed(Exception):
    pass


def test_the_commands_of_the_page_exist(monkeypatch):
    parse = argparse.ArgumentParser.parse_args

    def stop_after_parsing(self, args=None, namespace=None):
        parse(self, args, namespace)
        raise Parsed

    monkeypatch.setattr(argparse.ArgumentParser, "parse_args", stop_after_parsing)
    commands = [line for _, _, language, code in BLOCKS if language == "sh" for line in code.splitlines() if line]
    assert commands
    for line in commands:
        words = shlex.split(line, comments=True)
        assert words[0] == "vector", line
        with pytest.raises(Parsed):
            main(words[1:])


def test_the_links_of_the_page_exist():
    def anchor(heading: str) -> str:
        # As GitHub does: it keeps the invisible variation selector of an emoji.
        return re.sub("[^\\w\\- \ufe0f]", "", heading.lower()).replace(" ", "-")

    for target in re.findall(r"\]\(([^)]+)\)", TEXT):
        file, _, part = target.partition("#")
        path = PAGE.parent / file if file else PAGE
        assert path.is_file(), target
        headings = {anchor(found) for found in re.findall(r"^#{1,4} (.+)$", path.read_text(encoding="utf-8"), re.M)}
        assert not part or part in headings, target
