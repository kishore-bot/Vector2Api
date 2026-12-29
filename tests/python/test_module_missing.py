"""What `vector2 check` says when the app imports a module that is not installed."""

import subprocess
import sys

import pytest

try:
    from vector2 import mail
except ImportError:
    mail = None


def check(tmp_path, source: str) -> str:
    (tmp_path / "main.py").write_text(source, encoding="utf-8")
    run = "import sys; from vector2._engine import main; sys.exit(main())"
    done = subprocess.run(
        [sys.executable, "-c", run, "check", "main.py"],
        cwd=tmp_path, capture_output=True, text=True, timeout=60,
    )
    assert done.returncode == 1, done.stdout + done.stderr
    return done.stderr


@pytest.mark.skipif(mail is not None, reason="the module mail is installed")
@pytest.mark.parametrize("line", ["import vector2.mail", "from vector2 import mail"])
def test_a_missing_module_says_how_to_install_it(tmp_path, line):
    assert "Run: vector2 install mail" in check(tmp_path, f"{line}\n")


@pytest.mark.skipif(mail is None, reason="needs the module mail installed")
def test_a_wrong_name_in_an_installed_module_keeps_its_traceback(tmp_path):
    said = check(tmp_path, "from vector2.mail import Typo\n")
    assert "Traceback" in said and "Typo" in said
    assert "vector2 install" not in said


def test_a_name_that_is_no_module_keeps_its_traceback(tmp_path):
    said = check(tmp_path, "import vector2.nothing_of_this_name\n")
    assert "Traceback" in said
    assert "vector2 install" not in said
