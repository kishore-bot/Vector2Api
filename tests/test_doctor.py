"""Tests for `vector doctor`."""

from vector2.cli.doctor import (
    Check,
    any_failed,
    check_buffer,
    check_engine,
    check_http3,
    check_os,
    check_python,
    diagnose,
    report,
)


def test_check_python():
    check = check_python((3, 15))
    assert check.ok
    assert check.detail == "3.15"
    check = check_python((3, 14))
    assert not check.ok
    assert "3.15" in check.fix


def test_check_engine():
    assert check_engine(lambda: None) == Check("engine", True, "loaded")

    def load():
        raise ImportError("no engine")

    check = check_engine(load)
    assert not check.ok
    assert "no engine" in check.detail
    assert "maturin" in check.fix


def test_check_engine_blocked_by_windows_does_not_advise_a_new_install():
    def load():
        raise ImportError("DLL load failed while importing _native: "
                          "An Application Control policy has blocked this file.")

    check = check_engine(load)
    assert not check.ok
    assert "not signed" in check.fix and "WSL" in check.fix
    assert "reinstall" not in check.fix


def test_check_os():
    assert check_os("Linux").ok
    check = check_os("Darwin")
    assert not check.ok
    assert check.detail == "Darwin"
    assert "WSL" in check.fix


def test_check_os_on_windows_says_what_needs_linux():
    # A warning, not a failure: the commands that work there still work.
    check = check_os("Windows")
    assert not check.ok and not check.needed
    assert check.detail.startswith("Windows, unsigned build. Works: new, dev, run, test")
    assert "Needs Linux (use WSL): profile, mcp, guard" in check.detail
    assert not any_failed([check_python((3, 15)), check])


def test_check_buffer(tmp_path):
    path = tmp_path / "rmem_max"
    path.write_text("4194304\n")
    assert check_buffer(path).ok
    path.write_text("212992\n")
    check = check_buffer(path)
    assert not check.ok
    assert "sudo sysctl -w net.core.rmem_max=4194304" in check.fix
    assert check_buffer(tmp_path / "missing") == Check("udp buffer", True, "unknown")
    path.write_text("abc")
    assert check_buffer(path) == Check("udp buffer", True, "unknown")


def test_check_http3():
    def run_ok():
        return "curl 8.0\nFeatures: HTTP3 SSL"

    assert check_http3(run_ok).ok

    def run_bad():
        return "Features: SSL"

    assert not check_http3(run_bad).ok

    def run_missing():
        raise FileNotFoundError("curl")

    check = check_http3(run_missing)
    assert not check.ok
    assert check.detail == "curl not found"
    assert check.fix


def test_report():
    checks = [
        Check("python", True, "3.15"),
        Check("os", False, "Windows", "Use Linux. On Windows use WSL."),
    ]
    expected = "ok    python: 3.15\nFAIL  os: Windows. Use Linux. On Windows use WSL."
    assert report(checks) == expected
    assert report([Check("x", False, "d")]) == "FAIL  x: d"
    assert report([Check("x", False, "d", needed=False)]) == "warn  x: d"
    assert report([]) == ""


def test_any_failed():
    ok = [Check("a", True, "x"), Check("b", True, "y")]
    bad = [Check("a", True, "x"), Check("b", False, "y")]
    assert not any_failed(ok)
    assert any_failed(bad)
    assert not any_failed([])
    assert not any_failed([Check("a", False, "x", needed=False)])


def test_diagnose():
    checks = diagnose()
    assert [check.name for check in checks] == [
        "python",
        "engine",
        "os",
        "udp buffer",
        "curl http3",
    ]
    assert len(checks) == 5
    assert all(isinstance(check, Check) for check in checks)
