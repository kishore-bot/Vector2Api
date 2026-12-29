"""`[[programs]]`: `vector2 guard ARGS` starts the program beside this Python. A
throwaway environment holds a stand-in program, so the guard module needs no
install."""

import os
import subprocess
import sys
import venv
from pathlib import Path

import pytest

import vector2

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="the stand-in is a shell script")


def environment(tmp_path: Path) -> Path:
    venv.create(tmp_path / "env", symlinks=True)
    python = tmp_path / "env" / "bin" / "python"
    site = next((tmp_path / "env" / "lib").glob("python*/site-packages"))
    (site / "vector2.pth").write_text(str(Path(vector2.__file__).parent.parent))
    return python


def stand_in(python: Path) -> None:
    program = python.parent / "v2-guard"
    program.write_text('#!/bin/sh\nfor word in "$@"; do printf "%s|" "$word"; done\ncat\nexit 7\n')
    program.chmod(0o755)


def vector2_run(python: Path, folder: Path, *args: str, given: str = "") -> subprocess.CompletedProcess:
    command = [str(python), "-m", "vector2", *args]
    return subprocess.run(command, cwd=folder, input=given, capture_output=True, text=True, timeout=60)


def test_arguments_input_and_exit_code_are_the_programs_own(tmp_path):
    python = environment(tmp_path)
    stand_in(python)
    # A broken app and a broken vector.toml do not matter: neither is read.
    (tmp_path / "app.py").write_text("this is not python (")
    (tmp_path / "vector.toml").write_text("[broken")
    done = vector2_run(python, tmp_path, "guard", "--app", "x y", "--flavor=zzz", "-", given="in")
    assert (done.stdout, done.returncode) == ("--app|x y|--flavor=zzz|-|in", 7), done.stderr


def test_a_program_that_is_not_installed_says_what_to_run(tmp_path):
    done = vector2_run(environment(tmp_path), tmp_path, "guard")
    assert done.returncode == 1
    assert "vector2 install guard" in done.stderr


def test_the_word_is_in_the_help(tmp_path):
    (tmp_path / "vector.toml").write_text("[broken")
    done = vector2_run(environment(tmp_path), tmp_path, "--help")
    assert done.returncode == 0, done.stderr
    assert "vector2 guard" in done.stdout
    assert "vector2 context" in done.stdout
    assert os.listdir(tmp_path)
