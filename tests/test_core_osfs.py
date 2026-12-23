"""Platform helpers in vector2.core.osfs. These run on Linux and on Windows."""

import asyncio
import os
import stat
import subprocess
import sys
from types import SimpleNamespace

import pytest

from vector2.core import osfs
from vector2.core.errors import StartupError


def test_is_link_recognises_symlinks_and_reparse_points():
    regular = SimpleNamespace(st_mode=stat.S_IFREG | 0o644, st_file_attributes=0x20)
    assert osfs.is_link(regular) is False
    assert osfs.is_link(SimpleNamespace(st_mode=stat.S_IFREG | 0o644)) is False
    assert osfs.is_link(SimpleNamespace(st_mode=stat.S_IFLNK | 0o777)) is True
    assert osfs.is_link(SimpleNamespace(st_mode=stat.S_IFREG, st_file_attributes=0x400)) is True


def test_refuse_link_rejects_a_symlink_and_accepts_a_file(tmp_path):
    target = tmp_path / "target.txt"
    target.write_text("x", encoding="utf-8")
    link = tmp_path / "link.txt"
    try:
        os.symlink(target, link)
    except OSError:
        pytest.skip("this system cannot create symlinks")
    with pytest.raises(OSError):
        osfs.refuse_link(link)
    assert osfs.refuse_link(target).st_size == 1


def test_kill_group_stops_a_child_process():
    options = {} if osfs.WINDOWS else {"start_new_session": True}
    process = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"], **options)
    try:
        osfs.kill_group(process)
        assert process.wait(timeout=30) != 0
    finally:
        if process.poll() is None:
            process.kill()
            process.wait(timeout=30)


def test_sigkill_has_a_value_on_every_platform():
    assert isinstance(osfs.SIGKILL, int)


@pytest.fixture
def loop_choice(monkeypatch):
    """No VECTOR_LOOP from the environment, and no fallback said yet."""
    monkeypatch.delenv(osfs.LOOP_VARIABLE, raising=False)
    monkeypatch.setattr(osfs, "_told", False)
    return monkeypatch


async def _loop_type():
    return type(asyncio.get_running_loop())


@pytest.mark.skipif(not osfs.UVLOOP_PLATFORM, reason="uvloop runs on Linux and macOS")
def test_uvloop_is_the_default_on_linux_and_macos(loop_choice, capsys):
    import uvloop

    assert osfs.selector_loop_factory() is uvloop.new_event_loop
    assert osfs.selector_loop_factory("uvloop") is uvloop.new_event_loop
    assert asyncio.run(_loop_type(), loop_factory=osfs.selector_loop_factory()) is uvloop.Loop
    assert capsys.readouterr().err == ""


def test_asyncio_gives_the_platform_loop(loop_choice, capsys):
    factory = osfs.selector_loop_factory("asyncio")
    assert factory is (asyncio.SelectorEventLoop if osfs.WINDOWS else None)
    loop_type = asyncio.run(_loop_type(), loop_factory=factory)
    assert issubclass(loop_type, asyncio.SelectorEventLoop)
    assert capsys.readouterr().err == ""


@pytest.mark.skipif(not osfs.UVLOOP_PLATFORM, reason="uvloop runs on Linux and macOS")
def test_the_environment_wins_over_the_setting(loop_choice):
    import uvloop

    loop_choice.setenv(osfs.LOOP_VARIABLE, "asyncio")
    assert osfs.selector_loop_factory("uvloop") is None
    loop_choice.setenv(osfs.LOOP_VARIABLE, "uvloop")
    assert osfs.selector_loop_factory("asyncio") is uvloop.new_event_loop


@pytest.mark.parametrize("given", ["environment", "setting"])
def test_an_unknown_loop_is_refused(loop_choice, given):
    if given == "environment":
        loop_choice.setenv(osfs.LOOP_VARIABLE, "trio")
    with pytest.raises(StartupError, match="uvloop or asyncio, not 'trio'"):
        osfs.selector_loop_factory("uvloop" if given == "environment" else "trio")


def test_the_setting_is_checked_in_vector_toml():
    from vector2.config.settings import Config

    assert Config({}).server.loop == "uvloop"
    assert Config({"server": {"loop": "asyncio"}}).server.loop == "asyncio"
    with pytest.raises(StartupError, match="loop: must be one of"):
        Config({"server": {"loop": "trio"}})


def test_windows_keeps_its_selector_loop_without_a_word(loop_choice, capsys):
    loop_choice.setattr(osfs, "WINDOWS", True)
    assert osfs.selector_loop_factory() is asyncio.SelectorEventLoop
    assert osfs.selector_loop_factory("asyncio") is asyncio.SelectorEventLoop
    assert capsys.readouterr().err == ""


def test_another_system_falls_back_to_asyncio_once(loop_choice, capsys):
    loop_choice.setattr(osfs, "WINDOWS", False)
    loop_choice.setattr(osfs, "UVLOOP_PLATFORM", False)
    assert osfs.selector_loop_factory() is None
    assert osfs.selector_loop_factory() is None
    err = capsys.readouterr().err
    assert err.count("\n") == 1 and "uvloop does not run on" in err and "using the asyncio event loop" in err


def test_a_missing_uvloop_falls_back_to_asyncio_once(loop_choice, capsys):
    loop_choice.setattr(osfs, "WINDOWS", False)
    loop_choice.setattr(osfs, "UVLOOP_PLATFORM", True)
    loop_choice.setitem(sys.modules, "uvloop", None)  # import uvloop raises ImportError
    assert osfs.selector_loop_factory() is None
    assert osfs.selector_loop_factory("uvloop") is None
    err = capsys.readouterr().err
    assert err.count("\n") == 1 and err.startswith("vector2: uvloop cannot be imported")
    assert osfs.selector_loop_factory("asyncio") is None
    assert capsys.readouterr().err == ""


def test_check_selector_loop_accepts_a_selector_loop():
    loop = asyncio.SelectorEventLoop()
    try:
        osfs.check_selector_loop(loop)
    finally:
        loop.close()


def test_check_selector_loop_refuses_other_loops_on_windows(monkeypatch):
    monkeypatch.setattr(osfs, "WINDOWS", True)

    class ProactorLikeLoop:
        pass

    with pytest.raises(StartupError, match="SelectorEventLoop"):
        osfs.check_selector_loop(ProactorLikeLoop())


def test_check_selector_loop_ignores_loop_type_off_windows(monkeypatch):
    monkeypatch.setattr(osfs, "WINDOWS", False)
    osfs.check_selector_loop(object())
