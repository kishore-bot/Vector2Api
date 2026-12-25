"""The publish and release workflows: who may upload or write, with what, and what the docs say.

These checks read the YAML as text, so they need no YAML parser. They never run a workflow
and never talk to an index or to GitHub."""

import re
from pathlib import Path

ROOT = Path(__file__).parent.parent
WORKFLOWS = ROOT / ".github/workflows"
PUBLISH = (WORKFLOWS / "publish.yml").read_text(encoding="utf-8")
BUILD = (WORKFLOWS / "build-wheels.yml").read_text(encoding="utf-8")
ASSETS = (WORKFLOWS / "release-assets.yml").read_text(encoding="utf-8")
WHEELS = (WORKFLOWS / "wheels.yml").read_text(encoding="utf-8")
PROMOTE = (WORKFLOWS / "release-prod.yml").read_text(encoding="utf-8")
RELEASING = (ROOT / "docs/dev/releasing.md").read_text(encoding="utf-8")
CARGO = (ROOT / "Cargo.toml").read_text(encoding="utf-8")
DOC = (ROOT / "docs/dev/publishing.md").read_text(encoding="utf-8")
INSTALL = (ROOT / "docs/dev/getting-started.md").read_text(encoding="utf-8")


def jobs(text: str) -> dict[str, str]:
    """Each top-level job under `jobs:`, mapped to its text."""
    body = text.split("\njobs:\n", 1)[1]
    parts = re.split(r"^  ([A-Za-z0-9_-]+):\n", body, flags=re.M)
    return dict(zip(parts[1::2], parts[2::2]))


def test_triggers_are_explicit():
    assert re.search(r"^on:\n  workflow_dispatch:\n", PUBLISH, re.M)
    assert not re.search(r"^  (push|pull_request|release|schedule):", PUBLISH, re.M)
    assert re.search(r"^  release:\n    types: \[published\]", ASSETS, re.M)
    assert re.search(r"^  workflow_call:\n", BUILD, re.M)


def test_every_action_is_pinned_by_commit_sha():
    for text in (PUBLISH, BUILD, ASSETS, WHEELS, PROMOTE):
        uses = re.findall(r"^\s*(?:- )?uses: (\S+)", text, re.M)
        assert uses, "a workflow uses no actions?"
        for ref in uses:
            if ref.startswith("./"):
                continue
            assert re.fullmatch(r"[\w.-]+/[\w.-]+@[0-9a-f]{40}", ref), ref


def test_no_api_token_or_secret_is_used():
    for text in (PUBLISH, BUILD, ASSETS):
        assert "secrets." not in text
        assert "password" not in text.lower()
        assert "PYPI_API_TOKEN" not in text


UPLOADS = {"testpypi", "testpypi-server", "pypi", "pypi-server"}


def test_only_the_upload_jobs_can_write_to_an_index():
    found = jobs(PUBLISH)
    assert set(found) == {"build"} | UPLOADS
    writers = {name for name, text in found.items() if "id-token: write" in text}
    assert writers == UPLOADS
    publishers = {name for name, text in found.items() if "pypa/gh-action-pypi-publish@" in text}
    assert publishers == UPLOADS
    assert "id-token" not in BUILD and "id-token" not in ASSETS
    assert "pypa/gh-action-pypi-publish" not in BUILD and "pypa/gh-action-pypi-publish" not in ASSETS


def test_each_upload_runs_in_its_own_environment():
    found = jobs(PUBLISH)
    for name in UPLOADS:
        text, test = found[name], name.startswith("testpypi")
        assert re.search(rf"^    environment:\n      name: {name}$", text, re.M)
        assert ("repository-url: https://test.pypi.org/legacy/" in text) == test
        assert f"if: inputs.target == '{'testpypi' if test else 'pypi'}'" in text
        # One publisher covers one project, so each job uploads one package.
        package = "vector2_server" if name.endswith("-server") else "vector2api"
        assert f"find dist -type f ! -name '{package}-*' -delete" in text
    # The server first: the `native` extra of vector2api needs it.
    assert "needs: [build, testpypi-server]" in found["testpypi"]
    assert "needs: [build, pypi-server]" in found["pypi"]
    assert "needs: build\n" in found["testpypi-server"] and "needs: build\n" in found["pypi-server"]


def test_publish_builds_through_the_shared_workflow():
    assert "uses: ./.github/workflows/build-wheels.yml" in PUBLISH
    assert "contents: write" not in PUBLISH and "contents: write" not in BUILD


def test_release_assets_write_only_in_the_attach_job():
    found = jobs(ASSETS)
    writers = {name for name, text in found.items() if "contents: write" in text}
    assert writers == {"attach"}
    assert "gh release upload" in found["attach"] and "--clobber" in found["attach"]
    assert "uses: ./.github/workflows/build-wheels.yml" in found["build"]


def test_wheels_workflow_still_publishes_nothing():
    assert "pypa/gh-action-pypi-publish" not in WHEELS
    assert "packages-dir" not in WHEELS


def test_only_the_signing_job_has_secrets_and_a_token():
    found = jobs(WHEELS)
    for name, text in found.items():
        signs = name == "sign"
        assert ("id-token: write" in text) == signs, name
        assert ("attestations: write" in text) == signs, name
        assert ("secrets." in text) == signs, name
        assert ("attest-build-provenance@" in text) == signs, name


def test_the_signing_job_runs_for_dev_and_prod_in_its_environment_without_tests():
    sign = jobs(WHEELS)["sign"]
    assert "\n    if: github.ref == 'refs/heads/dev' || github.ref == 'refs/heads/prod'\n" in sign
    assert "\n    environment: signing\n" in sign
    for runs_built_code in ("pytest", "sign_wheel.py smoke", "import vector2", "maturin-action"):
        assert runs_built_code not in sign
    # release-prod.yml calls the workflow, which may not get more than its caller grants.
    caller = jobs(PROMOTE)["test"]
    assert "uses: ./.github/workflows/wheels.yml" in caller and "id-token: write" in caller


def test_the_signed_wheel_keeps_the_artifact_name():
    found = jobs(WHEELS)
    assert "name: wheel-${{ matrix.name }}" in found["wheels"]
    assert "name: server-wheel-${{ matrix.name }}" in found["server-wheels"]
    assert "name: wheel-windows-x86_64\n          path: dist/*.whl\n          overwrite: true" in found["sign"]
    assert "needs: sign\n" in found["signed-smoke"]


def test_releasing_docs_name_the_environment():
    assert "`signing`" in RELEASING and "environment:signing" in RELEASING


def test_shipped_builds_use_the_dist_profile():
    assert "[profile.dist]\ninherits = \"release\"\ndebug = \"none\"\nstrip = \"symbols\"" in CARGO
    assert "[profile.release]\nopt-level = 3\nlto = \"fat\"\ncodegen-units = 1" in CARGO
    assert "rustflags" not in CARGO and "target-cpu" not in BUILD
    build_args = re.findall(
        r"^          command: build\n(?:          working-directory: .*\n)?          args: (.*)",
        BUILD,
        re.M,
    )
    assert len(build_args) == len(re.findall(r"^          command: build$", BUILD, re.M)) == 7
    assert all(args.startswith("--profile dist ") for args in build_args)
    assert "--release" not in BUILD


def test_pgo_is_an_input_and_its_steps_are_gated():
    assert re.search(r"^      pgo:\n        description: .*\n        type: boolean\n        default: true$", BUILD, re.M)
    pgo_steps = re.findall(r"- name: PGO .*\n        if: (.*)", BUILD)
    assert len(pgo_steps) == 6
    assert all("inputs.pgo" in cond for cond in pgo_steps)
    assert "-Cprofile-generate=%s/pgo-raw" in BUILD
    assert "-Cprofile-use=%s/pgo-merged.profdata" in BUILD
    assert "/io" not in BUILD  # the container mounts the checkout at its own path


def test_pgo_trains_the_wheel_on_an_app_with_a_database():
    training = BUILD.split("- name: PGO 2 of 4", 1)[1].split("- name: PGO 3 of 4", 1)[0]
    runs = training.split("LLVM_PROFILE_FILE=")[1:]
    assert any("scripts/perf/train_engine_pgo.py" in run and "--pg-bin" in run for run in runs)
    assert all(run.startswith('"$GITHUB_WORKSPACE/pgo-raw/') for run in runs)


def test_server_pgo_is_gated_and_builds_only_the_optimized_wheel_for_upload():
    server = jobs(BUILD)["server-wheels"]
    gate = "matrix.name == 'linux-x86_64' && inputs.pgo"
    steps = dict(re.findall(r"^      - name: (.+)\n((?:(?!      - ).*\n)*)", server, re.M))
    pgo_steps = [step for name, step in steps.items() if name.startswith("Server PGO - ")]
    assert len(pgo_steps) == 6
    assert all(f"        if: {gate}\n" in step for step in pgo_steps)
    assert f"        if: ${{{{ !({gate}) }}}}" in steps["Build the vector2-server wheel"]

    toolchain = "rust-toolchain: ${{ steps.server-rust.outputs.version }}"
    instrumented = steps["Server PGO - build the instrumented wheel"]
    optimized = steps["Server PGO - build the optimized wheel"]
    for step in (instrumented, optimized):
        assert toolchain in step
        assert 'manylinux: "2_28"' in step
        assert "working-directory: crates/v2-server" in step
    assert "--out server-pgo-instrumented " in instrumented
    assert "-Cprofile-generate=" in instrumented
    assert "--out server-dist " in optimized
    assert "-Cprofile-use=" in optimized
    assert "path: crates/v2-server/server-dist/*.whl" in server


def test_server_pgo_requires_training_and_nonempty_profiles():
    server = jobs(BUILD)["server-wheels"]
    assert "rustup component add llvm-tools --toolchain stable" in server
    assert "profiles=(server-pgo/raw/*.profraw)" in server
    assert 'if (( ${#profiles[@]} == 0 )); then' in server
    assert 'for profile in "${profiles[@]}"; do test -s "$profile"; done' in server
    assert '"$SERVER_LLVM_PROFDATA" merge --failure-mode=any' in server
    assert "test -s server-pgo/merged.profdata" in server
    markers = (
        "--out server-pgo/exporter ",
        "-Cprofile-generate=",
        "scripts/perf/train_server_pgo.py",
        '"$SERVER_LLVM_PROFDATA" merge',
        "-Cprofile-use=",
        "actions/upload-artifact@",
    )
    positions = [server.index(marker) for marker in markers]
    assert positions == sorted(positions)


def test_docs_name_the_workflows_and_the_environments():
    assert "publish.yml" in DOC and "release-assets.yml" in DOC and "build-wheels.yml" in DOC
    assert all(f"`{name}`" in DOC for name in UPLOADS)
    assert "pip install vector2api" in INSTALL
    assert "not on PyPI" not in INSTALL


def test_every_place_that_names_the_version_has_the_current_one():
    import tomllib

    version = tomllib.loads((ROOT / "pyproject.toml").read_text(encoding="utf-8"))["project"]["version"]
    assert tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]["package"]["version"] == version
    places = {
        ".github/workflows/publish.yml": r"dist/vector2(?:_server|api)-([0-9.]+)\*",
        "python/vector2/ai/connect.py": r'"name": "Vector2API", "version": "([^"]+)"',
        "python/vector2/ai/mcp.py": r'"name": "Vector2API", "version": "([^"]+)"',
        "python/vector2/ai/mcp_client.py": r'"name": "Vector2API", "version": "([^"]+)"',
        "python/vector2/devtools/mcp/protocol.py": r'server_version = "([^"]+)"',
    }
    for name, pattern in places.items():
        found = re.findall(pattern, (ROOT / name).read_text(encoding="utf-8"))
        assert found and set(found) == {version}, name
    assert f"\n## {version} " in (ROOT / "CHANGELOG.md").read_text(encoding="utf-8")
