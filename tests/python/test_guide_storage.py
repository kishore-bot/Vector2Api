"""Runs the example of docs/storage.md: its vector.toml and app against `vector2 dev`,
its curl commands, and the faults it names. Needs the modules `local` and `files`."""

import re
import shlex
import shutil
import socket
import subprocess
import sys
import time
import tomllib
from pathlib import Path

import pytest

import vector2

pytest.importorskip("vector2.storage")
if sys.platform == "win32" or not shutil.which("curl") or not shutil.which("bash"):
    pytest.skip("needs bash and curl", allow_module_level=True)

ROOT = Path(__file__).resolve().parents[2]
PAGE = (ROOT / "docs" / "storage.md").read_text(encoding="utf-8")


def blocks(language: str) -> list[str]:
    return re.findall(rf"^```{language}\n(.*?)^```", PAGE, re.M | re.S)


def changed(text: str, old: str, new: str) -> str:
    assert old in text, old
    return text.replace(old, new)


class Server:
    def __init__(self, folder: Path, config: str):
        with socket.socket() as found:
            found.bind(("127.0.0.1", 0))
            self.port = found.getsockname()[1]
        self.folder, self.log = folder, folder / "server.log"
        (folder / "vector.toml").write_text(config, encoding="utf-8")
        (folder / "app.py").write_text(blocks("python")[0], encoding="utf-8")

    def keep_key(self):
        """The first commands of the page: the key goes into the vault."""
        words = "set -euo pipefail\nvector2() { " + shlex.quote(sys.executable) + ' -m vector2 "$@"; }\n'
        done = subprocess.run(["bash", "-c", words + blocks("sh")[0]], cwd=self.folder, capture_output=True,
                              text=True, timeout=60)
        assert done.returncode == 0, done.stderr
        return self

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

    def curl(self, path: str, token: str = "ann-token", *words: str) -> tuple[int, str]:
        asked = ["curl", "-sk", "-w", "\n%{http_code}", f"https://127.0.0.1:{self.port}{path}", *words]
        if token:
            asked += ["-H", f"authorization: Bearer {token}"]
        out = subprocess.run(asked, capture_output=True, text=True, timeout=30, cwd=self.folder).stdout
        body, status = out.rsplit("\n", 1)
        return int(status), body


def test_the_example_and_its_commands_work_as_written(tmp_path):
    with Server(tmp_path, blocks("toml")[0]).keep_key() as server:
        script = blocks("sh")[1]
        assert "127.0.0.1:8443" in script
        ran = subprocess.run(["bash", "-c", "set -eu\n" + script.replace(":8443", f":{server.port}")],
                             cwd=tmp_path, capture_output=True, text=True, timeout=60)
        assert ran.returncode == 0, (ran.stderr, server.log.read_text())
        assert ran.stdout == '"notes/a.txt"\n["notes/a.txt"]\nmilk\nmilk\n', (ran.stdout, server.log.read_text())

        assert server.curl("/notes/names", token="")[0] == 401
        assert server.curl("/notes/a.txt", "eve-token")[0] == 404
        status, body = server.curl("/notes/names", "eve-token")
        assert (status, body) == (200, "[]")
        status, body = server.curl("/notes/add", "ann-token", "-F", "name=../x", "-F", "file=@note.txt")
        assert status == 422 and "E_VALIDATION" in body, body
        link = server.curl("/notes/link?name=a.txt")[1].strip('"')
        assert link.startswith("/files?")
        status, body = server.curl(link[:-1] + ("0" if link[-1] != "0" else "1"), "")
        assert status == 403, (status, body)
        status, body = server.curl("/notes/nothing.txt")
        assert status == 404 and "E_NOT_FOUND" in body, body


def test_the_limits_of_a_file_and_of_a_link(tmp_path):
    config = changed(blocks("toml")[0], "max_size = 5242880", "max_size = 4\nmax_link_seconds = 60")
    with Server(tmp_path, config).keep_key() as server:
        (tmp_path / "note.txt").write_text("milk and more")
        status, body = server.curl("/notes/add", "ann-token", "-F", "name=a.txt", "-F", "file=@note.txt")
        assert status == 413 and "E_TOO_LARGE" in body, body
        assert server.curl("/notes/names")[1] == "[]"
        # The page's route asks for 10 minutes, which is now too long.
        status, body = server.curl("/notes/link?name=a.txt")
        assert status == 422 and "E_VALIDATION" in body, body


def test_a_link_needs_the_key_and_the_key_is_never_in_the_open(tmp_path):
    with Server(tmp_path, blocks("toml")[0]) as server:
        status, body = server.curl("/notes/link?name=a.txt")
        assert status == 500 and "E_INTERNAL" in body, body
        assert "secrets set storage.signing_key" in server.log.read_text()
    key = "not-a-real-key-" * 3
    for module, line in (("local", f'signing_key = "{key}"'), ("s3", f'bucket = "b"\nsecret_key = "{key}"')):
        if module == "s3" and not (Path(vector2.__file__).parent / "modules" / "s3").is_dir():
            continue
        config = changed(blocks("toml")[0], 'kind = "local"', f'kind = "{module}"\n{line}').replace('"local", ', f'"{module}", ')
        (tmp_path / "vector.toml").write_text(config, encoding="utf-8")
        done = subprocess.run([sys.executable, "-m", "vector2", "check"], cwd=tmp_path, capture_output=True, text=True,
                              timeout=60)
        said = done.stdout + done.stderr
        assert done.returncode != 0 and "in the open" in said and key not in said, said


def test_the_settings_of_the_page_are_those_of_the_module():
    code = (ROOT / "modules/storage/core/src/settings.rs").read_text(encoding="utf-8")
    known = set(re.findall(r'"(\w+)"', code.split("const KEYS")[1].split("];")[0]))
    table = PAGE.split("| `[storage]` |")[1].split("\n\n")[0]
    first = [row.split("|")[1] for row in table.splitlines() if row.startswith("| `")]
    assert {name for cell in first for name in re.findall(r"`(\w+)`", cell)} == known
    assert tomllib.loads(blocks("toml")[0])["storage"]["kind"] == "local"
