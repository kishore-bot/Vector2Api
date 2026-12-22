"""Inspect the locked release inputs without contacting package registries."""

from __future__ import annotations

from importlib import metadata
from pathlib import Path, PurePosixPath
import re
import tomllib
from urllib.parse import quote

from vector2.core.errors import CliError


_LOCK_BYTES = 8 * 1024 * 1024
_PACKAGES = 8192
_ARTIFACTS_PER_PACKAGE = 512
_APPROVED = frozenset({"MIT", "Apache-2.0", "BSD-2-Clause", "BSD-3-Clause", "ISC"})
_CRATES_IO = frozenset({
    "registry+https://github.com/rust-lang/crates.io-index",
    "sparse+https://index.crates.io/",
})
_PYPI = {"registry": "https://pypi.org/simple"}
_PYTHON_NAME = re.compile(r"[A-Za-z0-9]+(?:[-_.]+[A-Za-z0-9]+)*")
_RUST_NAME = re.compile(r"[A-Za-z][A-Za-z0-9_-]*")
_PYTHON_VERSION = re.compile(
    r"(?:[0-9]+!)?[0-9]+(?:\.[0-9]+)*(?:(?:a|b|rc)[0-9]+)?"
    r"(?:\.post[0-9]+)?(?:\.dev[0-9]+)?(?:\+[a-z0-9]+(?:\.[a-z0-9]+)*)?"
)
_SEMVER_NUMBER = r"(?:0|[1-9][0-9]*)"
_RUST_VERSION = re.compile(
    rf"{_SEMVER_NUMBER}\.{_SEMVER_NUMBER}\.{_SEMVER_NUMBER}"
    r"(?:-[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?"
    r"(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?"
)
_PYPI_FILE = re.compile(r"https://files\.pythonhosted\.org/[-A-Za-z0-9_./%+]+")
_SHA256 = re.compile(r"sha256:[0-9a-f]{64}")
_SPDX_TOKEN = re.compile(r"[ \t]+|[()]|[A-Za-z0-9][A-Za-z0-9.-]*\+?")
_LOCK_ERROR = "E_RELEASE_LOCK: Regenerate the Python lockfile in a reviewed environment."
_CARGO_ERROR = "E_RELEASE_LOCK: Run Cargo metadata with the full locked offline resolution."
_SOURCE_ERROR = "E_RELEASE_SOURCE: Resolve third-party dependencies from PyPI or crates.io."
_LICENSE_ERROR = "E_RELEASE_LICENSE: Supply verified SPDX evidence for the exact locked release."
_POLICY_ERROR = "E_RELEASE_LICENSE: Use an approved license or record an exact reviewed exception."


def _matches(pattern: re.Pattern, value, limit: int = 128) -> bool:
    return isinstance(value, str) and len(value) <= limit and bool(pattern.fullmatch(value))


def _python_name(name: str) -> str:
    return re.sub(r"[-_.]+", "-", name).lower()


def _read_lock(path: Path) -> list:
    try:
        with path.open("rb") as stream:
            contents = stream.read(_LOCK_BYTES + 1)
        if len(contents) > _LOCK_BYTES:
            raise CliError(_LOCK_ERROR)
        lock = tomllib.loads(contents.decode("utf-8"))
    except (OSError, ValueError, RecursionError):
        raise CliError(_LOCK_ERROR) from None
    packages = lock.get("package")
    if type(lock.get("version")) is not int or lock["version"] != 1:
        raise CliError(_LOCK_ERROR)
    if not isinstance(packages, list) or not 0 < len(packages) <= _PACKAGES:
        raise CliError(_LOCK_ERROR)
    return packages


def _python_artifacts(package: dict) -> None:
    wheels = package.get("wheels", [])
    if not isinstance(wheels, list) or len(wheels) > _ARTIFACTS_PER_PACKAGE:
        raise CliError(_LOCK_ERROR)
    artifacts = [*wheels]
    if "sdist" in package:
        artifacts.append(package["sdist"])
    if not artifacts:
        raise CliError(_LOCK_ERROR)
    for artifact in artifacts:
        if not isinstance(artifact, dict) or not _matches(_SHA256, artifact.get("hash")):
            raise CliError(_LOCK_ERROR)
        if not _matches(_PYPI_FILE, artifact.get("url"), 2048):
            raise CliError(_SOURCE_ERROR)


def _license_expression(value: str, *, cargo: bool = False) -> tuple[str, bool]:
    if not isinstance(value, str) or not 0 < len(value) <= 512:
        raise CliError(_LICENSE_ERROR)
    # Cargo accepts slash-delimited alternatives in older crate manifests.
    if cargo:
        value = value.replace("/", " OR ")
    tokens = []
    offset = 0
    while offset < len(value):
        match = _SPDX_TOKEN.match(value, offset)
        if match is None:
            raise CliError(_LICENSE_ERROR)
        token = match[0]
        if not token.isspace():
            if tokens and tokens[-1] not in {"(", ")"} and token not in {"(", ")"}:
                if value[offset - 1] not in " \t":
                    raise CliError(_LICENSE_ERROR)
            tokens.append(token)
        offset = match.end()
    if len(tokens) > 64:
        raise CliError(_LICENSE_ERROR)

    index = 0
    def take(token: str) -> bool:
        nonlocal index
        if index == len(tokens) or tokens[index] != token:
            return False
        index += 1
        return True

    def identifier() -> str:
        nonlocal index
        if index == len(tokens) or tokens[index] in {"(", ")", "AND", "OR", "WITH"}:
            raise CliError(_LICENSE_ERROR)
        token = tokens[index]
        index += 1
        return token

    def term() -> bool:
        if take("("):
            permitted = alternation()
            if not take(")"):
                raise CliError(_LICENSE_ERROR)
            return permitted
        permitted = identifier() in _APPROVED
        if take("WITH"):
            identifier()
            permitted = False
        return permitted

    def conjunction() -> bool:
        permitted = term()
        while take("AND"):
            permitted = term() and permitted
        return permitted

    def alternation() -> bool:
        permitted = conjunction()
        while take("OR"):
            permitted = conjunction() or permitted
        return permitted

    permitted = alternation()
    if index != len(tokens):
        raise CliError(_LICENSE_ERROR)
    expression = " ".join(tokens).replace("( ", "(").replace(" )", ")")
    return expression, permitted


def _review_license(
    purl: str, reported: str | None, catalog: dict[str, str], exceptions: set[str], *, cargo: bool
) -> str:
    reviewed = catalog.get(purl)
    if reported is None:
        if reviewed is None:
            raise CliError(_LICENSE_ERROR)
        evidence = _license_expression(reviewed)
    else:
        evidence = _license_expression(reported, cargo=cargo)
        if reviewed is not None and _license_expression(reviewed)[0] != evidence[0]:
            raise CliError(_LICENSE_ERROR)
    expression, permitted = evidence
    if not permitted and (purl not in exceptions or reviewed is None):
        raise CliError(_POLICY_ERROR)
    return expression


def _component(kind: str, ecosystem: str, name: str, version: str) -> dict:
    purl = f"pkg:{ecosystem}/{name}@{quote(version, safe='')}"
    return {"type": kind, "name": name, "version": version, "purl": purl, "bom-ref": purl}


def _python_components(path: Path, catalog: dict, exceptions: set) -> tuple[dict, list[dict]]:
    project = None
    dependencies = []
    for package in _read_lock(path):
        if not isinstance(package, dict):
            raise CliError(_LOCK_ERROR)
        name, version = package.get("name"), package.get("version")
        if not _matches(_PYTHON_NAME, name) or not _matches(_PYTHON_VERSION, version):
            raise CliError(_LOCK_ERROR)
        name = _python_name(name)
        source = package.get("source")
        if source in ({"editable": "."}, {"virtual": "."}):
            if project is not None or "sdist" in package or "wheels" in package:
                raise CliError(_SOURCE_ERROR)
            project = _component("application", "pypi", name, version)
            continue
        if source != _PYPI:
            raise CliError(_SOURCE_ERROR)
        _python_artifacts(package)
        component = _component("library", "pypi", name, version)
        reported = None
        try:
            distribution = metadata.distribution(name)
            if distribution.version == version:
                reported = distribution.metadata.get("License-Expression")
        except metadata.PackageNotFoundError:
            pass
        except (OSError, ValueError):
            raise CliError(_LICENSE_ERROR) from None
        expression = _review_license(component["purl"], reported, catalog, exceptions, cargo=False)
        component["licenses"] = [{"expression": expression}]
        dependencies.append(component)
    if project is None:
        raise CliError(_LOCK_ERROR)
    return project, dependencies


def _cargo_components(data: dict, catalog: dict, exceptions: set) -> list[dict]:
    if not isinstance(data, dict) or type(data.get("version")) is not int or data["version"] != 1:
        raise CliError(_CARGO_ERROR)
    packages = data.get("packages")
    members = data.get("workspace_members")
    workspace = data.get("workspace_root")
    resolution = data.get("resolve")
    if not isinstance(packages, list) or not 0 < len(packages) <= _PACKAGES:
        raise CliError(_CARGO_ERROR)
    if not isinstance(members, list) or not 0 < len(members) <= len(packages):
        raise CliError(_CARGO_ERROR)
    if not isinstance(workspace, str) or not workspace.startswith("/") or len(workspace) > 4096:
        raise CliError(_CARGO_ERROR)
    if not isinstance(resolution, dict) or not isinstance(resolution.get("nodes"), list):
        raise CliError(_CARGO_ERROR)
    nodes = resolution["nodes"]
    if len(nodes) != len(packages) or not all(isinstance(node, dict) for node in nodes):
        raise CliError(_CARGO_ERROR)
    resolved_ids = _ids([node.get("id") for node in nodes])
    member_ids = _ids(members)
    workspace_path = PurePosixPath(workspace)
    if ".." in workspace_path.parts:
        raise CliError(_CARGO_ERROR)

    output = []
    package_ids = set()
    for package in packages:
        if not isinstance(package, dict) or "source" not in package:
            raise CliError(_CARGO_ERROR)
        name, version, package_id = package.get("name"), package.get("version"), package.get("id")
        if not _matches(_RUST_NAME, name) or not _matches(_RUST_VERSION, version):
            raise CliError(_CARGO_ERROR)
        if not isinstance(package_id, str) or package_id not in resolved_ids or package_id in package_ids:
            raise CliError(_CARGO_ERROR)
        package_ids.add(package_id)
        source = package["source"]
        component = _component("library", "cargo", name, version)
        reported = package.get("license")
        if source is None:
            manifest = package.get("manifest_path")
            if not isinstance(manifest, str) or len(manifest) > 4096:
                raise CliError(_CARGO_ERROR)
            manifest_path = PurePosixPath(manifest)
            if (package_id not in member_ids or not manifest_path.is_relative_to(workspace_path)
                    or ".." in manifest_path.parts or manifest_path.name != "Cargo.toml"):
                raise CliError(_SOURCE_ERROR)
        elif not isinstance(source, str) or source not in _CRATES_IO or package_id in member_ids:
            raise CliError(_SOURCE_ERROR)
        if source is not None or reported is not None:
            expression = _review_license(component["purl"], reported, catalog, exceptions, cargo=True)
            component["licenses"] = [{"expression": expression}]
        output.append(component)
    if not member_ids <= package_ids:
        raise CliError(_CARGO_ERROR)
    return output


def _ids(values: list) -> set[str]:
    if not all(isinstance(value, str) and 0 < len(value) <= 4096 for value in values):
        raise CliError(_CARGO_ERROR)
    result = set(values)
    if len(result) != len(values):
        raise CliError(_CARGO_ERROR)
    return result


def artifact_inventory(
    uv_lock: Path, cargo_metadata: dict, *, licenses: dict[str, str], exceptions: set[str]
) -> dict:
    """Return a deterministic CycloneDX inventory of the checked offline resolutions."""
    application, python = _python_components(uv_lock, licenses, exceptions)
    cargo = _cargo_components(cargo_metadata, licenses, exceptions)
    components = sorted((*python, *cargo), key=lambda item: item["purl"])
    purls = {component["purl"] for component in components}
    if len(purls) != len(components) or application["purl"] in purls:
        raise CliError("E_RELEASE_LOCK: Resolve duplicate packages in the dependency inventory.")
    return {
        "$schema": "http://cyclonedx.org/schema/bom-1.6.schema.json",
        "bomFormat": "CycloneDX",
        "specVersion": "1.6",
        "version": 1,
        "metadata": {"component": application},
        "components": components,
    }
