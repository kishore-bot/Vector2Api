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


def test_selector_loop_factory_matches_the_platform():
    factory = osfs.selector_loop_factory()
    if osfs.WINDOWS:
        assert factory is asyncio.SelectorEventLoop
    else:
        assert factory is None


async def _loop_type():
    return type(asyncio.get_running_loop())


def test_asyncio_run_with_the_factory_gives_a_selector_loop():
    loop_type = asyncio.run(_loop_type(), loop_factory=osfs.selector_loop_factory())
    assert issubclass(loop_type, asyncio.SelectorEventLoop)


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
