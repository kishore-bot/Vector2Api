"""The CLI regenerates offline exports from an app declaration."""

import json
import os
import subprocess
from pathlib import Path

import pytest
from conftest import SYMLINKS

from vector2.cli.main import main


APP = """
from dataclasses import dataclass
from vector2 import App, Caller, Flow, command, query, stream, unit

@dataclass
class Input:
    amount: int

@unit(path='/')
class Catalog:
    @query(public=True, path='/items/{item}')
    def item(self, item: int) -> int:
        return item

    @command(allow='catalog:write', path='/items')
    def change(self, value: Input) -> int:
        return value.amount

    @stream(public=True, path='/events')
    async def events(self) -> Flow[int]:
        yield 1

app = App(Catalog, tokens={'private-fixture-marker': Caller('sample', 'operator', ('catalog:write',))}, config={})
"""


@pytest.fixture
def exported(tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    Path("app.py").write_text(APP, encoding="utf-8")
    outputs = {
        "openapi": tmp_path / "api" / "openapi.json",
        "postman": tmp_path / "api" / "postman.json",
        "bruno": tmp_path / "api" / "bruno",
    }
    for name, path in outputs.items():
        assert main(["export", name, "--output", str(path)]) == 0
    return outputs


def test_cli_writes_deterministic_files_and_never_exports_tokens(exported, monkeypatch):
    def capture():
        return {file.relative_to(Path.cwd()): file.read_bytes()
                for path in exported.values() for file in ([path] if path.is_file() else sorted(path.rglob("*")))
                if file.is_file()}

    initial = capture()
    assert initial
    monkeypatch.setenv("VECTOR_TOKEN", "private-env-marker")
    for name, path in exported.items():
        assert main(["export", name, "--output", str(path)]) == 0
    assert capture() == initial
    assert all(b"private-" not in data and b"\r" not in data for data in initial.values())
    info = json.loads(exported["openapi"].read_bytes())
    assert set(info["paths"]) == {"/items", "/items/{item}", "/events"}
    collection = json.loads(exported["postman"].read_bytes())
    assert len(collection["item"]) == 3
    assert len(list(exported["bruno"].rglob("*.bru"))) >= 3


@SYMLINKS
def test_export_refuses_symbolic_link_destination(tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    Path("app.py").write_text(APP, encoding="utf-8")
    actual = tmp_path / "private.txt"
    actual.write_text("retained", encoding="utf-8")
    link = tmp_path / "openapi.json"
    link.symlink_to(actual)
    assert main(["export", "openapi", "--output", str(link)]) == 1
    assert actual.read_text(encoding="utf-8") == "retained"


@pytest.mark.parametrize("kind", ["openapi", "postman"])
def test_independent_schema_validation(exported, kind):
    proof_path = os.environ.get("VECTOR_TEST_EXPORT_TOOLS")
    if not proof_path:
        pytest.skip("Set VECTOR_TEST_EXPORT_TOOLS to the offline verifier directory.")
    proof = Path(proof_path)
    python = proof / ".venv/bin/python"
    if kind == "openapi":
        command = [python, "-m", "openapi_spec_validator", exported["openapi"]]
    else:
        command = [python, "-c", "import json, sys; from pathlib import Path; "
                   "from jsonschema import Draft4Validator as V; "
                   "s, c = [json.loads(Path(p).read_bytes()) for p in sys.argv[1:]]; "
                   "V.check_schema(s); V(s).validate(c); print('Postman Collection 2.1 valid')",
                   proof / "postman-collection-v2.1.schema.json", exported["postman"]]
    subprocess.run(command, check=True, timeout=25)
