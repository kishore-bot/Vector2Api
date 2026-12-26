import hashlib
import os
import sys
from concurrent.futures import ThreadPoolExecutor

import pytest

from vector2.devtools.guard import store as guard_store

pytestmark = pytest.mark.skipif(sys.platform != "linux", reason="Guard state requires Linux")

_CANDIDATE = "vector.guard.toml"
_STATE = ".vector/guard/state.json"


def test_preview_and_approval_bind_exact_candidate_bytes(tmp_path):
    path = tmp_path / _CANDIDATE
    assert guard_store.rules(tmp_path) == {
        "digest": "", "forbidden_imports": [], "deny_tools": [], "review_tools": [],
    }
    assert guard_store.activity(tmp_path) == []
    assert not (tmp_path / ".vector").exists()
    first = b'forbidden_imports = ["app.internal"]\ndeny_tools = ["explain"]\nreview_tools = ["run_tests"]\n'
    path.write_bytes(first)
    info = guard_store.preview(tmp_path)
    digest = hashlib.sha256(first).hexdigest()
    assert info == {"digest": digest, "forbidden_imports": ["app.internal"],
                    "deny_tools": ["explain"], "review_tools": ["run_tests"]}
    with pytest.raises(ValueError):
        guard_store.rules(tmp_path)
    with pytest.raises(ValueError):
        guard_store.approve(tmp_path, "0" * 64)
    assert guard_store.activity(tmp_path) == []

    guard_store.approve(tmp_path, digest)
    assert guard_store.rules(tmp_path) == info
    [approval] = guard_store.activity(tmp_path)
    assert approval == {"timestamp": approval["timestamp"], "digest": digest, "stage": "rules",
                        "action": "approve", "decision": "ALLOW", "codes": []}
    assert approval["timestamp"].endswith("+00:00")

    path.write_bytes(first + b"# changed\n")
    assert guard_store.preview(tmp_path)["digest"] != digest
    with pytest.raises(ValueError):
        guard_store.approve(tmp_path, digest)
    with pytest.raises(ValueError):
        guard_store.rules(tmp_path)
    path.unlink()
    with pytest.raises(ValueError):
        guard_store.rules(tmp_path)


@pytest.mark.parametrize("contents", [
    b'unknown = "untrusted-value"',
    b'forbidden_imports = "app.internal"',
    b'forbidden_imports = [".app"]',
    b'forbidden_imports = ["app.class"]',
    b'forbidden_imports = ["app", "app"]',
    b'deny_tools = ["docs"]',
    b'deny_tools = ["unknown"]',
    b'review_tools = ["project_map"]',
    b'review_tools = [1]',
    b'review_tools = [',
    b'\xff',
    b'#' * (16 * 1024 + 1),
])
def test_bad_candidate_is_rejected_without_echo(tmp_path, contents):
    (tmp_path / _CANDIDATE).write_bytes(contents)
    with pytest.raises(ValueError) as error:
        guard_store.preview(tmp_path)
    assert "untrusted-value" not in str(error.value)


@pytest.mark.parametrize("kind", ["symbolic link", "hard link", "pipe"])
def test_candidate_refuses_unsafe_file_types(tmp_path, kind):
    outside = tmp_path / "original"
    outside.write_bytes(b'deny_tools = ["project_map"]')
    candidate = tmp_path / _CANDIDATE
    if kind == "symbolic link":
        candidate.symlink_to(outside)
    elif kind == "hard link":
        os.link(outside, candidate)
    else:
        os.mkfifo(candidate)
    with pytest.raises(OSError):
        guard_store.preview(tmp_path)


@pytest.mark.parametrize("part", [".vector", ".vector/guard", _STATE])
def test_state_never_follows_links_or_writes_to_target(tmp_path, part):
    outside = tmp_path / "outside"
    outside.mkdir()
    protected = tmp_path / part
    protected.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    protected.symlink_to(outside)
    with pytest.raises(OSError):
        guard_store.rules(tmp_path)
    with pytest.raises(OSError):
        guard_store.audit(tmp_path, "pre", "run_tests", "ALLOW", [])
    assert list(outside.iterdir()) == []


def test_project_root_and_state_permissions_are_checked(tmp_path):
    project = tmp_path / "project"
    project.mkdir()
    alias = tmp_path / "alias"
    alias.symlink_to(project)
    with pytest.raises(OSError):
        guard_store.activity(alias)
    project.chmod(0o770)
    with pytest.raises(OSError):
        guard_store.activity(project)
    project.chmod(0o750)

    guard_store.audit(project, "task", "check", "ALLOW", [])
    state = project / _STATE
    assert state.stat().st_mode & 0o777 == 0o600
    assert state.parent.stat().st_mode & 0o777 == 0o700
    state.chmod(0o644)
    with pytest.raises(OSError):
        guard_store.activity(project)
    state.chmod(0o600)
    state.parent.chmod(0o755)
    with pytest.raises(OSError):
        guard_store.rules(project)


def test_redacted_activity_rejects_unexpected_fields(tmp_path):
    for stage, action, decision, codes in [
        ("pre", "untrusted-value", "ALLOW", []),
        ("untrusted-value", "project_map", "ALLOW", []),
        ("pre", "project_map", "untrusted-value", []),
        ("pre", "project_map", "DENY", ["untrusted-value"]),
    ]:
        with pytest.raises(ValueError):
            guard_store.audit(tmp_path, stage, action, decision, codes)
    assert guard_store.activity(tmp_path) == []
    guard_store.audit(tmp_path, "pre", "unknown", "DENY", ["G001"])
    state = tmp_path / _STATE
    saved = state.read_text()
    assert "untrusted-value" not in saved
    state.write_text(saved.replace('"decision"', '"untrusted-value":"text","decision"'))
    with pytest.raises(ValueError) as error:
        guard_store.activity(tmp_path)
    assert "untrusted-value" not in str(error.value)


def test_concurrent_activity_is_bounded_without_losing_new_events(tmp_path):
    (tmp_path / _CANDIDATE).write_text('deny_tools = ["project_map"]\n')
    candidate = guard_store.preview(tmp_path)
    guard_store.approve(tmp_path, candidate["digest"])
    for _ in range(128):
        guard_store.audit(tmp_path, "pre", "project_map", "DENY", ["G001"])

    def record(index):
        guard_store.audit(tmp_path, "result", "check", "ALLOW", [f"G{100 + index}"])

    with ThreadPoolExecutor(max_workers=4) as worker:
        list(worker.map(record, range(16)))
    events = guard_store.activity(tmp_path)
    # The approval has its own quota, so the 128 checks are the only flood that is bounded here.
    assert len(events) == 129 and events[0]["action"] == "approve"
    checks = events[1:]
    assert all(event["codes"] == ["G001"] for event in checks[:-16])
    assert {event["codes"][0] for event in checks[-16:]} == {f"G{i}" for i in range(100, 116)}
    assert guard_store.rules(tmp_path) == candidate


def test_failed_state_replacement_preserves_approval_and_events(tmp_path, monkeypatch):
    path = tmp_path / _CANDIDATE
    original = b'deny_tools = ["project_map"]\n'
    path.write_bytes(original)
    old = guard_store.preview(tmp_path)
    guard_store.approve(tmp_path, old["digest"])
    events = guard_store.activity(tmp_path)
    path.write_bytes(b'deny_tools = ["explain"]\n')
    new = guard_store.preview(tmp_path)

    def fail_replace(*args, **kwargs):
        raise OSError("replacement failed")

    monkeypatch.setattr(guard_store.os, "replace", fail_replace)
    with pytest.raises(OSError):
        guard_store.approve(tmp_path, new["digest"])
    assert guard_store.activity(tmp_path) == events
    assert list((tmp_path / _STATE).parent.iterdir()) == [tmp_path / _STATE]
    path.write_bytes(original)
    assert guard_store.rules(tmp_path) == old
