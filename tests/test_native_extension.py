"""Build trusted examples and call each via a Vector2API operation."""

import os
import subprocess
import sys
from pathlib import Path

import pytest

from vector2 import App, NativeExtension, query, unit
from vector2.api.docs import render
from vector2.api.explain import explain
from vector2.cli.dashboard_data import graph
from vector2.cli.guard import Guard, Policy
from vector2.cli.mcp_project import inspect_project


ROOT = Path(__file__).resolve().parents[1]


@pytest.fixture(scope="module")
def examples(tmp_path_factory):
    target = tmp_path_factory.mktemp("native-extensions")
    include = ROOT / "native" / "include"
    sources = ROOT / "native" / "examples"
    sdk = ROOT / "crates" / "vector2-sdk" / "src" / "lib.rs"
    environments = {**os.environ, "LC_ALL": "C"}

    def build(*args):
        subprocess.run(args, check=True, env=environments, timeout=50)

    for compiler, standard, source, name in (
        ("gcc", "c23", "extension.c", "c"),
        ("g++", "c++26", "extension.cpp", "cpp"),
    ):
        build(compiler, f"-std={standard}", "-Wall", "-Wextra", "-Werror", "-fPIC",
              "-shared", "-I", include, sources / source, "-o", target / f"{name}.so")
    build("rustc", "--edition=2024", "--crate-name", "vector2_sdk", "--crate-type", "rlib",
          "-Dwarnings", sdk, "-o", target / "libvector2_sdk.rlib")
    build("rustc", "--edition=2024", "--crate-name", "fixture", "--crate-type", "cdylib",
          "--extern", f"vector2_sdk={target / 'libvector2_sdk.rlib'}", "-Dwarnings",
          sources / "extension.rs", "-o", target / "rust.so")
    for flag, name in (("-DTEST_ABI=131072", "wrong-version"), ("-DTEST_SIZE=8", "short")):
        build("gcc", "-std=c23", "-Wall", "-Werror", "-fPIC", "-shared",
              "-I", include, flag, sources / "extension.c", "-o", target / f"{name}.so")
    build("gcc", "-std=c23", "-Wall", "-Werror", "-fPIC", "-shared", "-I", include,
          "-DTEST_NULL_RUN", "-DTEST_RUN=NULL", sources / "extension.c", "-o", target / "no-callback.so")
    return target


@pytest.mark.parametrize(("language", "prefix"), [("c", "C:"), ("cpp", "C++:"), ("rust", "Rust:")])
async def test_extension_operation_and_bounds(tls, examples, language, prefix):
    @unit(path="/")
    class Transform:
        native: NativeExtension

        @query(public=True, path="/transform")
        def transform(self, value: str) -> str:
            return self.native.call(value.encode()).decode()

    extension = NativeExtension(examples / f"{language}.so", trusted=True)
    async with App(Transform, config={}, provide=[extension]).serve(**tls.files) as server:
        assert (await tls.get(server.port, "/transform?value=example")).json == prefix + "example"
    assert extension.call(b"") == prefix.encode()
    with pytest.raises(RuntimeError, match="input"):
        extension.call(b"x" * (1024 * 1024 + 1))
    with pytest.raises(RuntimeError, match="output"):
        extension.call(b"x" * (1024 * 1024))
    if language != "c":
        with pytest.raises(RuntimeError, match="did not complete"):
            extension.call(b"!")


@pytest.mark.skipif(sys.platform == "win32", reason="builds with gcc flags, and the Windows job has no gcc")
def test_startup_refuses_nontrusted_file_and_incompatible_abi(examples):
    with pytest.raises(ValueError, match="trusted=True"):
        NativeExtension(examples / "c.so")
    with pytest.raises(ValueError, match="existing"):
        NativeExtension(examples / "unavailable.so", trusted=True)
    with pytest.raises(ValueError, match="regular"):
        NativeExtension(examples, trusted=True)
    for name in ("wrong-version", "short", "no-callback"):
        with pytest.raises(ValueError, match="current Vector2API ABI"):
            NativeExtension(examples / f"{name}.so", trusted=True)


@pytest.mark.skipif(sys.platform != "linux", reason="Guard runs only on Linux")
def test_native_extension_tool_metadata_omits_library_paths(tmp_path, examples):
    extension = NativeExtension(examples / "c.so", trusted=True)
    app = App(config={}, provide=[extension])
    assert "Trusted ABI 1.0" in explain(app)
    assert "trusted native ABI 1.0" in render(app)
    (tmp_path / "app.py").write_text(
        'from vector2 import NativeExtension\n'
        'def implementation():\n'
        '    return NativeExtension("private-file-path.so", trusted=True)\n',
        encoding="utf-8",
    )
    project = inspect_project(tmp_path)
    rule = Guard(tmp_path, Policy()).check("live")
    assert project["native_extensions"] == rule["native_extensions"] == {"mode": "trusted", "abi": "1.0"}
    labels = graph(tmp_path, "routes")
    assert "Native extensions  trusted ABI 1.0" in labels
    assert "private-file-path" not in str((project, rule, labels))
