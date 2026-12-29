"""Runs the example of docs/mcp.md: its vector.toml and app against `vector2 dev`, and
its curl commands. Needs the module `mcp`, curl and bash."""

import json
import re
import shutil
import socket
import subprocess
import sys
import time
from pathlib import Path

import pytest

pytest.importorskip("vector2.mcp")
if sys.platform == "win32" or not shutil.which("curl") or not shutil.which("bash"):
    pytest.skip("needs bash and curl", allow_module_level=True)

ROOT = Path(__file__).resolve().parents[2]
PAGE = (ROOT / "docs" / "mcp.md").read_text(encoding="utf-8")


def blocks(language: str) -> list[str]:
    return re.findall(rf"^```{language}\n(.*?)^```", PAGE, re.M | re.S)


def changed(text: str, old: str, new: str) -> str:
    assert old in text, old
    return text.replace(old, new)


class Server:
    """`vector2 dev` with the files of the page."""

    def __init__(self, folder: Path, config: str, code: str = ""):
        with socket.socket() as found:
            found.bind(("127.0.0.1", 0))
            self.port = found.getsockname()[1]
        self.folder, self.log = folder, folder / "server.log"
        (folder / "vector.toml").write_text(config, encoding="utf-8")
        (folder / "app.py").write_text(code or blocks("python")[0], encoding="utf-8")

    def __enter__(self):
        with self.log.open("w") as out:
            self.run = subprocess.Popen([sys.executable, "-m", "vector2", "dev", "--port", str(self.port)],
                                        cwd=self.folder, stdout=out, stderr=subprocess.STDOUT)
        for _ in range(300):
            assert self.run.poll() is None, self.log.read_text()
            with socket.socket() as probe:
                if probe.connect_ex(("127.0.0.1", self.port)) == 0:
                    return self
            time.sleep(0.1)
        raise AssertionError(self.log.read_text())

    def __exit__(self, *fault):
        self.run.terminate()
        self.run.wait(timeout=30)

    def curl(self, *words: str, body: str | None = None, token: str = "ann-token", accept: str | None = None,
             version: str = "2025-11-25", path: str = "/mcp") -> tuple[int, str]:
        """One request; the status and everything that came back."""
        asked = ["curl", "-sk", "-i", f"https://127.0.0.1:{self.port}{path}",
                 "-H", f"accept: {accept or 'application/json, text/event-stream'}",
                 "-H", f"mcp-protocol-version: {version}", *words]
        if token:
            asked += ["-H", f"authorization: Bearer {token}"]
        if body is not None:
            asked += ["-H", "content-type: application/json", "-d", body]
        out = subprocess.run(asked, capture_output=True, text=True, timeout=30).stdout
        return int(out.split()[1]), out


def rpc(method: str, **params) -> str:
    return json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params})


def test_the_commands_of_the_page_give_the_answer_of_the_page(tmp_path):
    with Server(tmp_path, blocks("toml")[0]) as server:
        script = changed(blocks("sh")[0], "127.0.0.1:8443", f"127.0.0.1:{server.port}")
        ran = subprocess.run(["bash", "-c", "set -eu\n" + script], capture_output=True, text=True, timeout=60)
        assert ran.returncode == 0, (ran.stderr, server.log.read_text())
        answers = [json.loads(line) for line in ran.stdout.splitlines()]
        assert [tool["name"] for tool in answers[1]["result"]["tools"]] == ["Orders.cancel", "Orders.get"]
        assert answers[1]["result"]["tools"][1]["description"] == "One order of the shop, by its number."
        assert answers[1]["result"]["tools"][1]["annotations"] == {"readOnlyHint": True}
        assert answers[2] == json.loads(blocks("json")[0])


def test_the_faults_of_the_page(tmp_path):
    config = blocks("toml")[0] + 'permission = "agents"\norigins = ["https://app.example.com"]\n'
    with Server(tmp_path, config) as server:
        listed = rpc("tools/list")
        status, out = server.curl(body=listed, token="")
        assert status == 401 and "www-authenticate: Bearer" in out, out
        assert server.curl(body=listed, token="wrong")[0] == 401
        assert server.curl(body=listed)[0] == 403  # the permission is missing
        assert server.curl("-H", "origin: https://evil.example.com", body=listed)[0] == 403
        assert server.curl()[0] == 405
        assert server.curl("-X", "DELETE")[0] == 405


def test_the_faults_after_the_door(tmp_path):
    app_without = blocks("toml")[0]
    with Server(tmp_path, app_without) as server:
        listed = rpc("tools/list")
        assert server.curl(body=listed, accept="application/json")[0] == 406
        assert server.curl("-H", "content-type: text/plain", "-d", listed)[0] == 415
        status, out = server.curl(body=rpc("tools/list", _meta={
            "io.modelcontextprotocol/protocolVersion": "2026-07-28",
            "io.modelcontextprotocol/clientCapabilities": {}}), version="2026-07-28")
        assert status == 400 and "-32020" in out, out
        status, out = server.curl(body=listed, version="2024-11-05")
        assert status == 400 and "-32022" in out, out
        status, out = server.curl(body=rpc("tools/call", name="Orders.nothing"))
        assert status == 200 and "-32602" in out, out
        status, out = server.curl(body=rpc("tools/call", name="Orders.get", arguments={"order": "x"}))
        assert status == 200 and '"isError":true' in out and "E_VALIDATION" in out, out


@pytest.mark.parametrize("old, new, why", [
    ('tools = ["Orders.get"]', 'tools = ["Orders.gat"]', "no route of that name"),
    ('tools = ["Orders.get"]        # routes that only read\nwrites = ["Orders.cancel"]',
     'tools = ["Orders.get", "Orders.cancel"]', "changes data"),
])
def test_a_wrong_name_stops_the_start_and_check_says_the_line(tmp_path, old, new, why):
    config = changed(blocks("toml")[0], old, new)
    Server(tmp_path, config)
    line = next(at for at, text in enumerate(config.splitlines(), 1) if text.startswith("tools ="))
    for words, place in ((["run", "--flavor", "dev", "--port", "0"], ""), (["check"], f"vector.toml:{line}: error: ")):
        done = subprocess.run([sys.executable, "-m", "vector2", *words], cwd=tmp_path, capture_output=True,
                              text=True, timeout=60)
        said = done.stdout + done.stderr
        assert done.returncode != 0 and why in said and place in said, said


def test_a_guard_of_the_unit_holds_for_a_tool(tmp_path):
    guard = "@guard\nclass Closed:\n    def allow(self, call: Call) -> bool:\n        return False\n\n\n"
    code = changed(blocks("python")[0], "@unit\nclass Orders:", guard + "@unit(guards=(Closed,))\nclass Orders:")
    code = changed(code, "from vector2 import App, ", "from vector2 import App, Call, guard, ")
    with Server(tmp_path, blocks("toml")[0], code) as server:
        status, out = server.curl(body=rpc("tools/call", name="Orders.get", arguments={"order": 7}))
        assert status == 200 and '"isError":true' in out and "E_FORBIDDEN" in out, (out, server.log.read_text())


def test_the_settings_of_the_page_are_those_of_the_module():
    code = (ROOT / "modules/ai/mcp/src/settings/mod.rs").read_text(encoding="utf-8")
    known = set(re.findall(r'"(\w+)"', code.split("const KEYS")[1].split("];")[0]))
    table = PAGE.split("## Settings of `[mcp]`")[1].split("URLs are HTTPS")[0]
    assert set(re.findall(r"^\| `(\w+)` \|", table, re.M)) == known | {"path"}
