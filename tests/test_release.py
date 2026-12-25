"""Exercise the release command with checked local evidence and stubbed tools."""

import json
import subprocess
from pathlib import Path
from types import SimpleNamespace

import pytest

from vector2 import App, query, unit
from vector2.api.openapi import openapi
from vector2.cli import release
from vector2.cli.main import main
from vector2.config.settings import FLAVOR_VARIABLE
from vector2.core.errors import CliError


@unit
class Health:
    @query(public=True)
    def ready(self) -> bool:
        return True


@pytest.fixture
def gate(tmp_path, monkeypatch, tls):
    project = tmp_path / "private-project"
    project.mkdir()
    native = tmp_path / "private-native"
    native.mkdir()
    settings = SimpleNamespace(cert=tls.cert, key=tls.key)
    app = SimpleNamespace(
        _graph=SimpleNamespace(units=()),
        _config=SimpleNamespace(flavor="release", folder=project, server=settings),
        _tokens={},
    )
    state = SimpleNamespace(app=app, settings=settings, architecture=True, findings=[], failed_tool=None)
    monkeypatch.setenv(FLAVOR_VARIABLE, "dev")

    def load(target):
        assert target == str(project / "app.py")
        assert release.os.environ[FLAVOR_VARIABLE] == "release"
        return state.app

    monkeypatch.setattr(release, "load_app", load)
    monkeypatch.setattr(
        release.mcp_project, "inspect_project", lambda root: {"architecture": {"ok": state.architecture}}
    )
    monkeypatch.setattr(release.security, "scan_project", lambda target: state.findings)
    monkeypatch.setattr(release.security, "check_access", lambda app, target: ())

    state.current = openapi(App(Health))
    monkeypatch.setattr(release, "openapi", lambda app: state.current)
    state.baseline = project / "baseline.json"
    state.baseline.write_text(json.dumps(state.current), encoding="utf-8")
    state.wheel = project / "first.whl"
    state.wheel.write_bytes(b"checked-wheel")
    state.rebuilt = project / "rebuilt.whl"
    state.rebuilt.write_bytes(b"checked-wheel")
    monkeypatch.setattr(release, "inspect_wheel", Path.read_bytes)
    state.sbom = tmp_path / "sbom.json"
    state.lock = project / "uv.lock"
    state.lock.write_text(
        'version = 1\n[[package]]\nname = "example"\nversion = "1.0.0"\nsource = {virtual = "."}\n',
        encoding="utf-8",
    )
    state.migrations = project / "migrations"
    state.metadata = {
        "version": 1,
        "workspace_root": native.as_posix(),
        "workspace_members": ["native-id"],
        "packages": [
            {
                "id": "native-id", "name": "core", "version": "1.0.0", "source": None,
                "manifest_path": (native / "Cargo.toml").as_posix(),
            },
        ],
        "resolve": {"nodes": [{"id": "native-id"}]},
    }

    state.commands = []

    def run(cwd, argv, *, fix, **options):
        if argv[1:3] == ["-m", "coverage"]:
            tool = ("coverage", argv[3])
            assert cwd == project
            assert "COVERAGE_FILE" in options["env"]
        else:
            tool = tuple(argv[:2])
            assert cwd == (native if argv[0] in {"cargo", "bash"} else project)
        state.commands.append((tool, argv))
        if tool == state.failed_tool:
            raise CliError(fix)
        if tool == ("cargo", "metadata"):
            assert "--locked" in argv and "--offline" in argv
            return json.dumps(state.metadata).encode()
        return b""

    monkeypatch.setattr(release, "_run", run)
    state.argv = [
        "release", "check", "--app", str(project / "app.py"), "--native-root", str(native),
        "--previous-api", str(state.baseline), "--wheel", str(state.wheel), "--rebuilt-wheel", str(state.rebuilt),
        "--min-coverage", "80", "--sbom", str(state.sbom),
    ]
    return state


def test_release_check_writes_deterministic_sbom(gate, capsys):
    assert main(gate.argv) == 0
    captured = capsys.readouterr()
    for area in ("architecture", "quality", "security", "dependencies", "database", "api", "tests", "native", "package"):
        assert f"{area} OK" in captured.out
    assert "SBOM written" in captured.out
    assert captured.err == ""
    assert release.os.environ[FLAVOR_VARIABLE] == "dev"
    commands = dict(gate.commands)
    assert set(commands) == {
        ("ruff", "format"), ("ruff", "check"), ("ty", "check"), ("uv", "lock"), ("cargo", "metadata"),
        ("coverage", "run"), ("coverage", "report"), ("cargo", "fmt"), ("cargo", "clippy"), ("cargo", "test"),
        ("bash", "native/tests/sanitize.sh"),
    }
    assert "--branch" in commands["coverage", "run"]
    assert "--fail-under=80" in commands["coverage", "report"]
    assert "--offline" in commands["uv", "lock"]
    assert "warnings" in commands["cargo", "clippy"]
    document = json.loads(gate.sbom.read_bytes())
    assert document["bomFormat"] == "CycloneDX"
    assert document["metadata"]["component"]["purl"] == "pkg:pypi/example@1.0.0"
    assert [component["purl"] for component in document["components"]] == ["pkg:cargo/core@1.0.0"]
    assert "private-" not in gate.sbom.read_text(encoding="utf-8")

    another = gate.sbom.with_name("second.json")
    assert main([*gate.argv[:-1], str(another)]) == 0
    assert another.read_bytes() == gate.sbom.read_bytes()


@pytest.mark.parametrize(
    ("tool", "area", "message"),
    [
        (("ruff", "format"), "quality", "ruff format"),
        (("ruff", "check"), "quality", "Ruff lint"),
        (("ty", "check"), "quality", "ty type"),
        (("uv", "lock"), "dependencies", "uv.lock"),
        (("cargo", "metadata"), "dependencies", "Cargo.lock"),
        (("coverage", "run"), "tests", "pytest"),
        (("coverage", "report"), "tests", "coverage"),
        (("cargo", "fmt"), "native", "Format"),
        (("cargo", "clippy"), "native", "warnings"),
        (("cargo", "test"), "native", "Rust tests"),
        (("bash", "native/tests/sanitize.sh"), "native", "sanitizer"),
    ],
)
def test_release_tool_failures_refuse_sbom(gate, capsys, tool, area, message):
    gate.failed_tool = tool
    assert main(gate.argv) == 1
    captured = capsys.readouterr()
    assert f"{area} FAIL" in captured.out
    assert message in captured.out
    assert "private-" not in captured.out + captured.err
    assert not gate.sbom.exists()


@pytest.mark.parametrize(
    ("violation", "area", "message"),
    [
        ("architecture", "architecture", "cycles"),
        ("scan", "security", "offline vector check"),
        ("development", "security", "release settings"),
        ("missing certificate", "security", "TLS certificate"),
        ("migration", "database", "migration snapshots"),
        ("operation", "api", "was removed"),
        ("wheel", "package", "checksums match"),
        ("same wheel", "package", "independent builds"),
        ("lock", "dependencies", "lockfile"),
    ],
)
def test_release_evidence_failures_refuse_sbom(gate, capsys, violation, area, message):
    match violation:
        case "architecture":
            gate.architecture = False
        case "scan":
            gate.findings = ["private-finding"]
        case "development":
            gate.app._config.flavor = "dev"
        case "missing certificate":
            gate.settings.cert = None
        case "migration":
            gate.migrations.mkdir()
            (gate.migrations / "0001_private-migration.json").write_text("{}", encoding="utf-8")
        case "operation":
            gate.current["paths"].clear()
        case "wheel":
            gate.rebuilt.write_bytes(b"other-checked-wheel")
        case "same wheel":
            gate.argv[gate.argv.index("--rebuilt-wheel") + 1] = str(gate.wheel)
        case "lock":
            gate.lock.write_text("[[package", encoding="utf-8")
    assert main(gate.argv) == 1
    captured = capsys.readouterr()
    report = captured.out + captured.err
    assert f"{area} FAIL" in report
    assert message in report
    assert "private-" not in report
    assert not gate.sbom.exists()


def test_release_refuses_wrong_tls_private_key(gate, tmp_path, capsys):
    key = tmp_path / "private-other-key.pem"
    subprocess.run(
        ["openssl", "genpkey", "-algorithm", "EC", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-out", key],
        check=True, capture_output=True, stdin=subprocess.DEVNULL, timeout=15,
    )
    gate.settings.key = key
    assert main(gate.argv) == 1
    captured = capsys.readouterr()
    assert "security FAIL" in captured.out
    assert "matching private key" in captured.out
    assert "private-" not in captured.out + captured.err
    assert not gate.sbom.exists()


def test_release_refuses_existing_sbom_destination(gate, capsys):
    gate.sbom.write_bytes(b"original\n")
    assert main(gate.argv) == 1
    captured = capsys.readouterr()
    assert "new writable destination" in captured.out + captured.err
    assert gate.sbom.read_bytes() == b"original\n"



def test_release_forwards_exact_migration_approval(gate, capsys):
    from vector2.devtools.guard.task import _KEYS_SCHEMA
    from vector2.data.migrate import history

    keys = {history.KEYS: _KEYS_SCHEMA}
    app_table = {"columns": {"id": "bigint"}, "rules": {}, "indexes": {}}
    first = history.append(gate.migrations, [], "initial", keys | {"inventory": app_table}, {})
    destructive = history.append(gate.migrations, [first], "remove_inventory", keys, {})
    assert main([*gate.argv, "--approve-migration", first.checksum]) == 1
    assert "database FAIL" in capsys.readouterr().out
    assert not gate.sbom.exists()

    assert main([*gate.argv, "--approve-migration", destructive.checksum]) == 0
    assert "database OK" in capsys.readouterr().out
    assert gate.sbom.is_file()
