"""Narrow tests for the offline inventory and license gate."""

import json
from types import SimpleNamespace

from pytest import fixture, raises

from vector2.cli import release_deps
from vector2.core.errors import CliError


_PYTHON_PURL = "pkg:pypi/example-python@1.1.0"
_CARGO_PURL = "pkg:cargo/example-crate@2.1.0"
_PYTHON_LOCK = """
version = 1

[[package]]
name = "my-app"
version = "0.2.0"
source = { editable = "." }

[[package]]
name = "example_python"
version = "1.1.0"
source = { registry = "https://pypi.org/simple" }
sdist = { url = "https://files.pythonhosted.org/packages/source/example.tar.gz", hash = "sha256:" }
""".replace('"sha256:"', '"sha256:' + "a" * 64 + '"')


@fixture
def inputs(tmp_path, monkeypatch):
    def missing(name):
        raise release_deps.metadata.PackageNotFoundError(name)

    monkeypatch.setattr(release_deps.metadata, "distribution", missing)
    lock = tmp_path / "uv.lock"
    lock.write_text(_PYTHON_LOCK, encoding="utf-8")
    local = {
        "id": "path+file:///private-build-path/workspace/native",
        "name": "app-native",
        "version": "0.2.0",
        "source": None,
        "manifest_path": "/private-build-path/workspace/native/Cargo.toml",
    }
    external = {
        "id": "example-crate 2.1.0 (registry)",
        "name": "example-crate",
        "version": "2.1.0",
        "source": "registry+https://github.com/rust-lang/crates.io-index",
        "license": "MIT/Apache-2.0",
    }
    cargo = {
        "version": 1,
        "workspace_root": "/private-build-path/workspace",
        "workspace_members": [local["id"]],
        "packages": [local, external],
        "resolve": {"nodes": [{"id": package["id"]} for package in (local, external)]},
    }
    catalog = {_PYTHON_PURL: "ISC"}

    def inventory(exceptions=()):
        return release_deps.artifact_inventory(lock, cargo, licenses=catalog, exceptions=set(exceptions))

    return SimpleNamespace(
        lock=lock, local=local, external=external, cargo=cargo, catalog=catalog, inventory=inventory
    )


def test_stable_inventory_has_no_build_paths(inputs):
    inventory = inputs.inventory()
    assert inventory["bomFormat"] == "CycloneDX"
    assert inventory["metadata"]["component"]["purl"] == "pkg:pypi/my-app@0.2.0"
    components = inventory["components"]
    assert [item["purl"] for item in components] == ["pkg:cargo/app-native@0.2.0", _CARGO_PURL, _PYTHON_PURL]
    assert components[1]["licenses"] == [{"expression": "MIT OR Apache-2.0"}]
    assert components[2]["licenses"] == [{"expression": "ISC"}]
    original = json.dumps(inventory)
    assert "private-build-path" not in original
    inputs.cargo["packages"].reverse()
    inputs.cargo["resolve"]["nodes"].reverse()
    assert json.dumps(inputs.inventory()) == original


def test_pypi_artifacts_must_carry_a_hash(inputs):
    inputs.lock.write_text(_PYTHON_LOCK.replace("sha256:" + "a" * 64, "unverified"), encoding="utf-8")
    with raises(CliError, match="E_RELEASE_LOCK"):
        inputs.inventory()


def test_pypi_artifact_host_must_match_exactly(inputs):
    lock = _PYTHON_LOCK.replace("files.pythonhosted.org/", "files.pythonhosted.org.private-source.invalid/")
    inputs.lock.write_text(lock, encoding="utf-8")
    with raises(CliError, match="E_RELEASE_SOURCE") as caught:
        inputs.inventory()
    assert "private-source" not in str(caught.value)


def test_cargo_path_package_must_be_a_workspace_member(inputs):
    inputs.external["source"] = None
    inputs.external["manifest_path"] = "/private-build-path/workspace/third-party/Cargo.toml"
    with raises(CliError, match="E_RELEASE_SOURCE"):
        inputs.inventory()


def test_cargo_must_have_full_metadata(inputs):
    inputs.cargo["resolve"] = None
    with raises(CliError, match="E_RELEASE_LOCK"):
        inputs.inventory()


def test_spdx_and_binds_more_tightly_than_or(inputs):
    inputs.external["license"] = "MIT OR Apache-2.0 AND MPL-2.0"
    assert inputs.inventory()["components"][1]["licenses"] == [
        {"expression": "MIT OR Apache-2.0 AND MPL-2.0"}
    ]
    inputs.external["license"] = "(MIT OR Apache-2.0) AND MPL-2.0"
    with raises(CliError, match="E_RELEASE_LICENSE"):
        inputs.inventory()


def test_license_exception_requires_both_exact_purl_and_reviewed_expression(inputs):
    inputs.external["license"] = "MPL-2.0"
    with raises(CliError, match="E_RELEASE_LICENSE"):
        inputs.inventory({_CARGO_PURL})
    inputs.catalog[_CARGO_PURL] = "MPL-2.0"
    with raises(CliError, match="E_RELEASE_LICENSE"):
        inputs.inventory({"pkg:cargo/example-crate@2.0.0"})
    assert inputs.inventory({_CARGO_PURL})["components"][1]["licenses"] == [{"expression": "MPL-2.0"}]
    inputs.external["license"] = "Zlib"
    with raises(CliError, match="E_RELEASE_LICENSE"):
        inputs.inventory({_CARGO_PURL})


def test_installed_python_license_must_be_for_locked_version(inputs, monkeypatch):
    del inputs.catalog[_PYTHON_PURL]
    installed = SimpleNamespace(version="1.0.0", metadata={"License-Expression": "MIT"})
    monkeypatch.setattr(release_deps.metadata, "distribution", lambda name: installed)
    with raises(CliError, match="E_RELEASE_LICENSE"):
        inputs.inventory()
    installed.version = "1.1.0"
    assert inputs.inventory()["components"][2]["licenses"] == [{"expression": "MIT"}]


def test_license_with_malformed_untrusted_suffix_is_redacted(inputs):
    inputs.external["license"] = "MIT OR (private-data&unreviewed)"
    with raises(CliError, match="E_RELEASE_LICENSE") as caught:
        inputs.inventory()
    assert "private-data" not in str(caught.value)
