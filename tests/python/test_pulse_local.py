"""Who may read `/metrics`: the permission, and in dev or with `[pulse] local = true`
also a caller on this computer. Needs the module `pulse` installed, as
`tests/fixtures.sh` does; otherwise it is skipped."""

import importlib.util
from pathlib import Path

import pytest

from conftest import TCP
from vector2 import App, Caller, query, unit

if not (Path(importlib.util.find_spec("vector2").origin).parent / "pulse" / "module.toml").is_file():
    pytest.skip("the module pulse is not installed", allow_module_level=True)

TOKENS = {"reader": Caller("one", "ann", ("pulse.read",)), "other": Caller("one", "bob", ())}


@unit
class Hello:
    @query(public=True)
    def hello(self) -> str:
        return "hi"


@pytest.mark.parametrize("line, alone", [("", 200), ("local = true\n", 200), ("local = false\n", 401)])
async def test_who_reads_the_metrics(serving, tmp_path, monkeypatch, line, alone):
    monkeypatch.chdir(tmp_path)
    config = f'{TCP}[modules]\nuse = ["pulse"]\n[pulse]\nenabled = true\nmetrics = true\nhealth = true\n{line}'
    async with serving(App(Hello, tokens=TOKENS, config=config)) as (client, _):
        assert (await client.call("GET", "/metrics")).status == alone
        # A header that a proxy adds: somebody else asks.
        proxied = await client.call("GET", "/metrics", None, {"x-forwarded-for": "192.0.2.1"})
        assert proxied.status == 401
        assert (await client.call("GET", "/metrics", None, client.bearer("reader"))).status == 200
        if alone == 401:
            assert (await client.call("GET", "/metrics", None, client.bearer("other"))).status == 403
        # Health is for everybody.
        assert (await client.call("GET", "/healthz")).status == 200
