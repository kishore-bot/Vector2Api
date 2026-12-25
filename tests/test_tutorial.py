"""docs/dev/tutorial.md, run as it stands there, in a process and a folder of its own."""

import os
import re
import subprocess
import sys
from pathlib import Path

import vector2

ROOT = Path(__file__).parent.parent
FILE = re.compile(r"^`([\w/.]+)`:\n\n```(?:python|toml)\n(.*?)^```$", re.M | re.S)


def test_the_tutorial_works(tmp_path):
    files = dict(FILE.findall((ROOT / "docs/dev/tutorial.md").read_text(encoding="utf-8")))
    assert len(files) == 10, sorted(files)
    for name, text in files.items():
        path = tmp_path / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
        if path.parent not in (tmp_path, tmp_path / "tests"):
            (path.parent / "__init__.py").touch()

    env = {**os.environ, "PYTHONPATH": os.pathsep.join([str(Path(vector2.__file__).parent.parent), str(tmp_path)]), "PYTHONUTF8": "1"}
    for command in (["tables.py"], ["-m", "vector2.cli.main", "check"],
                    ["-m", "pytest", "-q", "-p", "no:cacheprovider", "tests"]):
        done = subprocess.run([sys.executable, *command], cwd=tmp_path, env=env, capture_output=True, text=True,
                              encoding="utf-8", timeout=120, check=False)
        assert done.returncode == 0, f"{command}: {done.stdout}{done.stderr}"
    assert (tmp_path / "tasks.db").exists() and "1 passed" in done.stdout
