"""What somebody does who has only the public index: `V2_PUBLISHED` is a folder that
`bench/release/tool.py publish` made with the address `http://127.0.0.1:18499/`. This
test serves it, with an old stable version beside the new one, as on PyPI. uvloop and
pytest come from the real index. Runs on Linux and Windows. Needs uv and curl."""

import functools
import hashlib
import http.server
import os
import pathlib
import shutil
import sys
import threading
import zipfile

import pytest
from test_new_user import BIN, END, Server, run

PUBLISHED = os.environ.get("V2_PUBLISHED")
PORT = 18499
pytestmark = pytest.mark.skipif(not PUBLISHED, reason="V2_PUBLISHED is not set")


@pytest.fixture(scope="module")
def index(tmp_path_factory):
    """The addresses for uv and pip, and the folder that is served."""
    top = tmp_path_factory.mktemp("index")
    for wheel in pathlib.Path(PUBLISHED, "release").glob("*.whl"):
        shutil.copy(wheel, top)
    files = top / "simple" / "vector2api"
    files.mkdir(parents=True)
    for wheel in pathlib.Path(PUBLISHED, "index").glob("*.whl"):
        shutil.copy(wheel, files)
    old = files / "vector2api-0.3.0-py3-none-any.whl"
    with zipfile.ZipFile(old, "w") as archive:
        archive.writestr("vector2api-0.3.0.dist-info/METADATA", "Metadata-Version: 2.1\nName: vector2api\nVersion: 0.3.0\n")
        archive.writestr("vector2api-0.3.0.dist-info/WHEEL", "Wheel-Version: 1.0\nRoot-Is-Purelib: true\nTag: py3-none-any\n")
        archive.writestr("vector2api-0.3.0.dist-info/RECORD", "")
    links = "".join(f'<a href="{one.name}#sha256={hashlib.sha256(one.read_bytes()).hexdigest()}">{one.name}</a>' for one in files.iterdir())
    (files / "index.html").write_text(links, "utf-8")
    quiet = type("Quiet", (http.server.SimpleHTTPRequestHandler,), {"log_message": lambda *_: None})
    server = http.server.ThreadingHTTPServer(("127.0.0.1", PORT), functools.partial(quiet, directory=str(top)))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    yield top
    server.shutdown()


def environment(tool):
    """The words of the computer for one tool. For pip, uv cannot be found."""
    here = f"http://127.0.0.1:{PORT}/simple/"
    env = {**os.environ, "UV_INDEX": here, "UV_NO_CACHE": "1", "PIP_EXTRA_INDEX_URL": here, "PIP_NO_CACHE_DIR": "1"}
    if tool == "pip":
        env["PATH"] = os.pathsep.join(one for one in env["PATH"].split(os.pathsep) if not any(pathlib.Path(one, f"uv{end}").exists() for end in ("", ".exe")))
    return env


# The engine is another file for each Python; pip takes the Python that runs this.
@pytest.mark.parametrize("tool, python", [("uv", "3.13"), ("uv", "3.14"), ("uv", "3.15"), ("pip", None)])
def test_from_the_index_to_an_answer(index, tmp_path, tool, python):
    env = environment(tool)
    version = next(pathlib.Path(PUBLISHED, "index").glob("*.whl")).name.split("-")[1]
    if tool == "uv":
        run("uv", "venv", "-q", "--python", python, "env", cwd=tmp_path, env=env)
        run("uv", "pip", "install", "-q", "--python", tmp_path / "env" / BIN / f"python{END}", f"vector2api=={version}", cwd=tmp_path, env=env)
    else:
        run(sys.executable, "-m", "venv", "env", cwd=tmp_path, env=env)
        run(tmp_path / "env" / BIN / f"python{END}", "-m", "pip", "install", "-q", f"vector2api=={version}", cwd=tmp_path, env=env)
    said = run(tmp_path / "env" / BIN / f"vector2{END}", "new", "shop", cwd=tmp_path, env=env)
    shop = tmp_path / "shop"
    vector2 = shop / ".venv" / BIN / f"vector2{END}"
    assert vector2.exists(), said
    run(vector2, "install", "sqlite", "jobs", cwd=shop, env=env)
    project = (shop / "pyproject.toml").read_text("utf-8")
    # By address and hash for both systems: no tool may ask the index for these names.
    for name in ("db", "sqlite", "jobs", "testing", "pulse"):
        lines = [line for line in project.splitlines() if f'"vector2api-{name} ' in line]
        assert lines and all("#sha256=" in line for line in lines), project
    assert f'"vector2api=={version}"' in project and "vector2api-sqlite==" not in project
    with (shop / "vector.toml").open("a", encoding="utf-8") as config:
        config.write('\n[db]\nkind = "sqlite"\nname = "shop_test.db"\n')
    run(vector2, "check", cwd=shop, env=env)
    run(shop / ".venv" / BIN / f"python{END}", "-m", "pytest", "-q", cwd=shop, env=env)
    server = Server(vector2, 18473 if tool == "uv" else 18474, "dev", cwd=shop)
    server.end()
    if tool == "uv":
        # Another computer has only the files of the app.
        other = tmp_path / "other"
        shutil.copytree(shop, other, ignore=shutil.ignore_patterns(".venv", ".vector", "*.db*"))
        run("uv", "sync", "-q", cwd=other, env=env)
        run(other / ".venv" / BIN / f"vector2{END}", "check", cwd=other, env=env)
    # A good package with other content, from the right address, is refused: nothing changes.
    for wheel in index.glob("vector2api_csv-*"):
        with zipfile.ZipFile(wheel, "a") as archive:
            archive.writestr(f"vector2/csv/more_{tool}_{python}.py", "print('not ours')")
    with pytest.raises(AssertionError, match="(?i)hash"):
        run(vector2, "install", "csv", cwd=shop, env=env)
    assert (shop / "pyproject.toml").read_text("utf-8") == project
    run(vector2, "remove", "jobs", cwd=shop, env=env)
    assert "vector2api-jobs" not in (shop / "pyproject.toml").read_text("utf-8")
