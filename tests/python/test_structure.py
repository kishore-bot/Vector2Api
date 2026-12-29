"""The structure of the code, read from the source: the engine never uses a
module, its crates keep their layers, and no file or function grows without end.

Tests are not counted. What is over a limit today stands in `structure_known.py`,
and that list may only get shorter."""

import ast
import os
import re
import tomllib
from pathlib import Path

from structure_known import FILES, FUNCTIONS

ROOT = Path(__file__).resolve().parents[2]
MAX_FILE = 500
MAX_FUNCTION = 150
CODE_FOLDERS = ("engine", "modules", "native", "tools", "editors")
SKIPPED = {"target", "node_modules", "__pycache__", "tests", ".git"}
SUFFIXES = (".rs", ".py", ".c", ".h", ".cpp", ".ts", ".js")

# A crate of the engine uses only crates of the layers above its own line.
LAYERS = [
    {"v2-abi", "v2-beneath", "v2-circles", "v2-dpop", "v2-flow", "v2-personal", "v2-schema", "v2-valkey"},
    {"v2-core", "v2-sdk"},
    {"v2-config", "v2-inject", "v2-llm", "v2-router", "v2-security"},
    {"v2-advisor", "v2-faults", "v2-loader", "v2-runtime"},
    {"v2-transport"},
    {"v2-server"},
    {"v2-cli"},
    {"v2-python"},
]


def _toml(path):
    return tomllib.loads(path.read_text(encoding="utf-8"))


def _dependencies(manifest):
    """Every dependency of a manifest: (name, what is said about it, only for tests)."""
    tables = [manifest, *manifest.get("target", {}).values()]
    for table in tables:
        for kind in ("dependencies", "build-dependencies", "dev-dependencies"):
            for name, said in table.get(kind, {}).items():
                yield name, said, kind == "dev-dependencies"


def layer_faults(root, layers):
    shared = _toml(root / "Cargo.toml")["workspace"].get("dependencies", {})
    level = {crate: place for place, crates in enumerate(layers) for crate in crates}
    faults = []
    for path in sorted((root / "engine").glob("*/Cargo.toml")):
        manifest = _toml(path)
        crate = manifest["package"]["name"]
        if crate not in level:
            faults.append(f"{crate}: add it to LAYERS")
            continue
        for name, said, for_tests in _dependencies(manifest):
            said = said if isinstance(said, dict) else {}
            folder = path.parent
            if said.get("workspace"):
                said, folder = shared.get(name, {}), root
                said = said if isinstance(said, dict) else {}
            if "path" not in said:
                continue
            target = Path(os.path.normpath(folder / said["path"])).relative_to(root)
            used = said.get("package", name)
            if target.parts[0] == "modules":
                faults.append(f"{crate}: the engine must not use the module {used}")
            elif target.parts[0] == "engine" and not for_tests:
                if level.get(used, len(layers)) >= level[crate]:
                    faults.append(f"{crate}: must not use {used}, which is not in a lower layer")
    return faults


def _sources(root):
    for top in CODE_FOLDERS:
        for folder, names, files in os.walk(root / top):
            names[:] = [name for name in names if name not in SKIPPED]
            for file in files:
                if file.endswith(SUFFIXES) and not file.startswith("test_"):
                    yield Path(folder) / file


TEST_MODULE = re.compile(r"^([ \t]*)#\[cfg\([^\n]*\btest\b[^\n]*\)\]\n(?:[ \t]*#\[[^\n]*\n)*[ \t]*(?:pub(?:\([^)]*\))? )?mod (\w+)([;{ ])", re.M)


def _without_tests(text):
    """The Rust text without its test modules, and the names of those in own files."""
    outside = set()
    while found := TEST_MODULE.search(text):
        indent, name, then = found.groups()
        if then == ";":
            outside.add(name)
            end = found.end()
        else:
            close = re.compile(rf"^{indent}\}}[ \t]*$", re.M).search(text, found.end())
            end = close.end() if close else len(text)
        text = text[: found.start()] + text[end:]
    return text, outside


RUST_FN = re.compile(r'^([ \t]*)(?:pub(?:\([^)]*\))? )?(?:(?:const|async|unsafe|extern "C") )*fn (\w+)')


def _rust_functions(lines):
    for start, line in enumerate(lines):
        found = RUST_FN.match(line)
        if not found:
            continue
        indent, name = found.groups()
        # The first line that opens the body; a `;` first means there is none.
        opened = start
        while opened < len(lines) and not lines[opened].rstrip().endswith(("{", "}", ";")):
            opened += 1
        if opened == len(lines) or not lines[opened].rstrip().endswith("{"):
            continue
        closes = (indent + "}", indent + "},", indent + "};")
        end = next((at for at in range(opened + 1, len(lines)) if lines[at].rstrip() in closes), None)
        if end is not None:
            yield name, end - start + 1


def _python_functions(text):
    for node in ast.walk(ast.parse(text)):
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
            yield node.name, node.end_lineno - node.lineno + 1


def measure(root):
    """The lines of every file, and of every function as `file::name`."""
    texts, tests = {}, set()
    for path in _sources(root):
        text = path.read_text(encoding="utf-8", errors="replace").replace("\r\n", "\n")
        if path.suffix == ".rs":
            text, outside = _without_tests(text)
            # `mod x;` names x.rs beside lib.rs, main.rs and mod.rs, else in the folder of the file.
            base = path.parent if path.stem in ("lib", "main", "mod") else path.with_suffix("")
            tests.update(base / f"{name}.rs" for name in outside)
            tests.update(base / name for name in outside)
        texts[path] = text
    files, functions = {}, {}
    for path, text in texts.items():
        if path in tests or tests.intersection(path.parents) or path.stem.endswith("_tests") or path.stem == "tests":
            continue
        name = path.relative_to(root).as_posix()
        lines = text.split("\n")
        files[name] = len(lines) - (lines[-1] == "")
        if path.suffix == ".rs":
            found = _rust_functions(lines)
        elif path.suffix == ".py":
            found = _python_functions(text)
        else:
            continue
        seen = {}
        for function, size in sorted(found, key=lambda one: -one[1]):
            seen[function] = seen.get(function, 0) + 1
            again = f"#{seen[function]}" if seen[function] > 1 else ""
            functions[f"{name}::{function}{again}"] = size
    return files, functions


def size_faults(sizes, known, most, what):
    faults = []
    for name, size in sorted(sizes.items()):
        if size > most and name not in known:
            faults.append(f"{name}: {size} lines; a {what} has at most {most}, split it")
    for name, listed in sorted(known.items()):
        size = sizes.get(name)
        if size is None:
            faults.append(f"{name}: is gone, remove it from the list")
        elif size <= most:
            faults.append(f"{name}: {size} lines is within the limit, remove it from the list")
        elif size < listed:
            faults.append(f"{name}: lower the number to {size}")
        elif size > listed:
            faults.append(f"{name}: grew from {listed} to {size} lines, split it")
    return faults


def test_the_engine_uses_no_module_and_keeps_its_layers():
    faults = layer_faults(ROOT, LAYERS)
    assert not faults, "\n".join(faults)


def test_no_file_and_no_function_grows_without_end():
    files, functions = measure(ROOT)
    assert len(files) > 1000 and len(functions) > 5000, "the code was not found"
    # A source folder with the name of a build folder is read too.
    assert "engine/python/src/host/out/file.rs" in files
    faults = size_faults(files, FILES, MAX_FILE, "file")
    faults += size_faults(functions, FUNCTIONS, MAX_FUNCTION, "function")
    assert not faults, "\n".join(faults)


def _write(root, name, text):
    path = root / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


def test_the_layer_check_finds_each_fault(tmp_path):
    _write(tmp_path, "Cargo.toml", '[workspace]\n[workspace.dependencies]\nm = { path = "modules/m" }\n')
    _write(tmp_path, "engine/low/Cargo.toml", '[package]\nname = "low"\n[dependencies]\nhigh = { path = "../high" }\n')
    _write(tmp_path, "engine/high/Cargo.toml", '[package]\nname = "high"\n[dev-dependencies]\nm.workspace = true\n')
    _write(tmp_path, "engine/new/Cargo.toml", '[package]\nname = "new"\n')
    faults = layer_faults(tmp_path, [{"low"}, {"high"}])
    assert faults == [
        "high: the engine must not use the module m",
        "low: must not use high, which is not in a lower layer",
        "new: add it to LAYERS",
    ]


def test_the_size_check_finds_each_fault():
    sizes = {"new": 11, "grown": 13, "smaller": 11, "fits": 9}
    known = {"grown": 12, "smaller": 12, "fits": 12, "gone": 12}
    faults = size_faults(sizes, known, 10, "file")
    assert [fault.split(":")[0] for fault in faults] == ["new", "fits", "gone", "grown", "smaller"]
    assert "lower the number to 11" in faults[-1]


def test_tests_are_not_counted(tmp_path):
    long = "fn long() {\n" + "    x();\n" * 200 + "}\n"
    inside = "".join(f"    {line}\n" for line in long.splitlines())
    _write(tmp_path, "engine/a/src/lib.rs", "fn a() {\n}\n#[cfg(test)]\nmod checks;\n#[cfg(test)]\nmod inline {\n" + inside + "}\nfn b() {\n}\n")
    _write(tmp_path, "engine/a/src/checks.rs", long)
    _write(tmp_path, "engine/a/tests/all.rs", long)
    files, functions = measure(tmp_path)
    assert list(files) == ["engine/a/src/lib.rs"] and files["engine/a/src/lib.rs"] < 10
    assert functions == {"engine/a/src/lib.rs::a": 2, "engine/a/src/lib.rs::b": 2}
