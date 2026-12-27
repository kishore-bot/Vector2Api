"""Runs the whole example of docs/login.md: its vector.toml, its app and its curl
commands against `vector2 dev`. Needs the modules `sqlite` and `login`, curl and bash."""

import os
import re
import shutil
import socket
import subprocess
import sys
import time
from pathlib import Path

import pytest

pytest.importorskip("vector2.login")
if sys.platform == "win32" or not shutil.which("curl") or not shutil.which("bash"):
    pytest.skip("needs bash and curl", allow_module_level=True)

PAGE = (Path(__file__).resolve().parents[2] / "docs" / "login.md").read_text(encoding="utf-8")


def blocks(language: str, text: str) -> list[str]:
    return re.findall(rf"^```{language}\n(.*?)^```", text, re.M | re.S)


def free_port() -> int:
    with socket.socket() as found:
        found.bind(("127.0.0.1", 0))
        return found.getsockname()[1]


def wait_for(port: int, server: subprocess.Popen, log: Path) -> None:
    for _ in range(300):
        assert server.poll() is None, log.read_text()
        with socket.socket() as probe:
            if probe.connect_ex(("127.0.0.1", port)) == 0:
                return
        time.sleep(0.1)
    raise AssertionError("the server did not start: " + log.read_text())


def test_the_login_guide_runs_as_written(tmp_path):
    (tmp_path / "vector.toml").write_text(blocks("toml", PAGE)[0], encoding="utf-8")
    (tmp_path / "app.py").write_text(blocks("python", PAGE)[0], encoding="utf-8")
    port = free_port()
    log = tmp_path / "server.log"
    with log.open("w") as out:
        server = subprocess.Popen(
            [sys.executable, "-m", "vector2", "dev", "--port", str(port)],
            cwd=tmp_path, stdout=out, stderr=subprocess.STDOUT, start_new_session=True,
        )
    try:
        wait_for(port, server, log)
        # The commands between "Use it" and "The routes", in one shell.
        part = PAGE.split("## Use it")[1].split("## The routes")[0]
        script = "set -eu\n" + "".join(f"echo ===\n{block}" for block in blocks("sh", part))
        script = script.replace("localhost:8443", f"localhost:{port}")
        script = script.replace("python -c", f"{sys.executable} -c")
        ran = subprocess.run(["bash", "-c", script], cwd=tmp_path, capture_output=True, text=True, timeout=120)
        assert ran.returncode == 0, (ran.stderr, log.read_text())
        _, _, first, refresh, last = ran.stdout.split("===\n")
        assert '"username":"ann"' in first and '["acme",' in first and first.strip().endswith("403"), first
        assert refresh.strip() == "403", refresh
        assert '"key":"vk_' in last and last.strip().endswith("204"), last
    finally:
        os.killpg(server.pid, 15)
        server.wait(timeout=30)


def test_the_example_with_accounts_runs(tmp_path, serving):
    """The second Python block: `Accounts` in a unit of your own."""
    team = blocks("python", PAGE)[1]
    toml = blocks("toml", PAGE)[0].replace('["orders:read"]', '["orders:read", "team:manage"]')
    (tmp_path / "vector.toml").write_text(toml, encoding="utf-8")
    code = blocks("python", PAGE)[0].replace("app = App(Orders)\n", team[team.index("@dataclass"):] + "\n\napp = App(Orders, Team)\n")
    imports = "from dataclasses import dataclass\nfrom vector2 import Secret\nfrom vector2.login import Accounts\n"
    (tmp_path / "app.py").write_text(imports + code, encoding="utf-8")
    run = [sys.executable, "-m", "vector2"]
    port = free_port()
    log = tmp_path / "server.log"
    with log.open("w") as out:
        server = subprocess.Popen([*run, "dev", "--port", str(port)], cwd=tmp_path, stdout=out,
                                  stderr=subprocess.STDOUT, start_new_session=True)
    try:
        wait_for(port, server, log)
        new = '{"username": "%s", "password": "correct horse battery"}'
        url = f"https://localhost:{port}"
        script = (
            f"set -eu\ncurl -sk -X POST {url}/auth/sign-up -H 'content-type: application/json' -d '{new % 'boss'}' > t\n"
            f"A=$({sys.executable} -c 'import json; print(json.load(open(\"t\"))[\"access_token\"])')\n"
            f"curl -sk -w '\\n%{{http_code}}' -X POST '{url}/team/add' -H \"authorization: Bearer $A\" "
            f"-H 'content-type: application/json' -d '{new % 'bea'}'\necho\n"
            f"curl -sk -o /dev/null -w '%{{http_code}}' -X POST {url}/auth/login -H 'content-type: application/json' -d '{new % 'bea'}'\n"
        )
        ran = subprocess.run(["bash", "-c", script], cwd=tmp_path, capture_output=True, text=True, timeout=120)
        lines = ran.stdout.split()
        assert ran.returncode == 0 and lines[-2:] == ["200", "200"], (ran.stdout, ran.stderr, log.read_text())
    finally:
        os.killpg(server.pid, 15)
        server.wait(timeout=30)


def test_the_commands_for_the_signing_key_run(tmp_path):
    """The last block: a key made with openssl is taken by the login."""
    (tmp_path / "vector.toml").write_text(blocks("toml", PAGE)[0], encoding="utf-8")
    (tmp_path / "app.py").write_text(blocks("python", PAGE)[0], encoding="utf-8")
    part = PAGE.split("## The signing key")[1]
    script = blocks("sh", part)[0].replace("vector2 ", f"{sys.executable} -m vector2 ")
    # The value is typed by a person; here it comes from the line before.
    lines = script.splitlines()
    make = next(line for line in lines if line.startswith("openssl"))
    lines = [f"{make} | {line}" if "secrets set login.key" in line else line for line in lines if line != make]
    ran = subprocess.run(["bash", "-c", "set -euo pipefail\n" + "\n".join(lines)], cwd=tmp_path,
                         capture_output=True, text=True, timeout=120)
    assert ran.returncode == 0, ran.stderr
    listed = subprocess.run([sys.executable, "-m", "vector2", "secrets", "list", "--flavor", "release"],
                            cwd=tmp_path, capture_output=True, text=True, timeout=60)
    assert "login.key" in listed.stdout, listed
    subprocess.run([sys.executable, "-m", "vector2", "db", "generate"], cwd=tmp_path, check=True,
                   capture_output=True, timeout=120)
    checked = subprocess.run([sys.executable, "-m", "vector2", "migrate", "--flavor", "release"],
                             cwd=tmp_path, capture_output=True, text=True, timeout=120)
    assert checked.returncode == 0, checked.stderr
