"""Bounded source checks for Guard's live stage."""

import ast
import warnings
from dataclasses import dataclass
from graphlib import CycleError, TopologicalSorter
from pathlib import Path

from vector2.devtools.checks.check import _writes_to_self
from vector2.devtools.mcp.project import _FUNCTIONS, _OPERATIONS, _ProjectFiles, _marks, inspect_project
from vector2.devtools.checks.security import _aliases

MESSAGES = {
    "G101": "Use spaces for indentation, remove trailing whitespace and end nonempty Python files with a newline",
    "G102": "Fix invalid Python syntax or the source encoding",
    "G103": "Annotate the parameters and return values of Vector routes and contracts",
    "G104": "Use explicit imports and exception types, and keep request state local to each handler",
    "G105": "Break import and unit dependency cycles and give units distinct names",
    "G106": "Access another feature through its unit contract or public schemas",
    "G107": "Replace the import forbidden by the protected rules with an allowed dependency",
    "G108": "Review files outside the inspection limits or excluded from safe inspection",
}


@dataclass(frozen=True, slots=True, order=True)
class Broken:
    """A rule that a file breaks. `file` is empty and `line` 0 for the project as a whole."""

    code: str
    file: str = ""
    line: int = 0


_HANDLERS = _OPERATIONS | {"vector2.contract"}
_PUBLIC_MODULES = {"schemas", "contract", "contracts"}


def _formatted(source: str) -> bool:
    return (not source or source.endswith(("\n", "\r"))) and all(
        line == line.rstrip(" \t") and "\t" not in line[:len(line) - len(line.lstrip(" \t"))]
        for line in source.splitlines()
    )


def _parse(files: _ProjectFiles, data: bytes) -> tuple[str, ast.Module]:
    with warnings.catch_warnings():
        warnings.simplefilter("ignore", SyntaxWarning)
        source, tree = files.source(data)
        # Compiling the AST also catches invalid statements such as top-level return.
        compile(tree, "<Guard source>", "exec", dont_inherit=True)
    return source, tree


def _imports(tree: ast.Module, package: tuple[str, ...]):
    """Yield the module, the optional imported member and the line, resolving relative imports."""
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            for alias in node.names:
                yield alias.name, "", node.lineno
        elif isinstance(node, ast.ImportFrom):
            if node.level > len(package):
                continue
            parts = node.module.split(".") if node.module else []
            if node.level:
                parts = [*package[:len(package) - node.level + 1], *parts]
            for alias in node.names:
                yield ".".join(parts), alias.name, node.lineno


def _crosses_boundary(source: str, module: str, member: str, units: dict[str, set[str]]) -> bool:
    owner = source.split(".")
    target = module.split(".")
    if len(owner) >= 2 and owner[0] == "features" and module == "features" and member:
        return member != owner[1]
    if min(len(owner), len(target)) < 2 or owner[0] != "features" or target[0] != "features":
        return False
    if owner[1] == target[1]:
        return False
    if len(target) == 2:
        return member not in _PUBLIC_MODULES
    if len(target) == 3 and target[2] == "unit":
        return member.startswith("_") or member not in units.get(module, ())
    if len(target) >= 3 and target[2] in _PUBLIC_MODULES:
        return any(part.startswith("_") for part in (*target[3:], member))
    return True


def _check_handlers(tree: ast.Module, aliases: dict[str, str], file: str, findings: set[Broken]) -> set[str]:
    names = set()
    for node in ast.walk(tree):
        if not isinstance(node, ast.ClassDef) or "vector2.unit" not in _marks(node.decorator_list, aliases):
            continue
        names.add(node.name)
        for method in node.body:
            if not isinstance(method, _FUNCTIONS) or not (_HANDLERS & _marks(method.decorator_list, aliases)):
                continue
            args = method.args
            parameters = (args.posonlyargs + args.args)[1:] + args.kwonlyargs
            parameters.extend(arg for arg in (args.vararg, args.kwarg) if arg is not None)
            if method.returns is None or any(param.annotation is None for param in parameters):
                findings.add(Broken("G103", file, method.lineno))
            findings.update(Broken("G104", file, node.lineno) for node in _writes_to_self(method))
    return names


def check_live(root: Path, rules: dict) -> list[str]:
    """Return fixed violation codes from static inspection without importing the project."""
    return sorted({broken.code for broken in find_live(root, rules)})


def find_live(root: Path, rules: dict) -> list[Broken]:
    """The same with the file and line of each violation."""
    findings: set[Broken] = set()
    forbidden = set(rules.get("forbidden_imports", ()))
    files = _ProjectFiles(root)
    units: dict[str, set[str]] = {}
    imports: dict[str, list[tuple[str, str, int]]] = {}
    paths: dict[str, str] = {}
    try:
        for path, data in files:
            parts, file = path.with_suffix("").parts, path.as_posix()
            package = parts[:-1]
            module = ".".join(package if parts[-1] == "__init__" else parts)
            if module in imports:
                findings.add(Broken("G108", file))
                continue
            try:
                source, tree = _parse(files, data)
            except (SyntaxError, LookupError, UnicodeError) as error:
                findings.add(Broken("G102", file, getattr(error, "lineno", None) or 0))
                files.skipped += 1
                continue
            except (ValueError, RecursionError):
                files.skipped += 1
                continue
            if not _formatted(source):
                findings.add(Broken("G101", file))
            findings.update(Broken("G104", file, node.lineno) for node in ast.walk(tree)
                            if isinstance(node, ast.ExceptHandler) and node.type is None)
            units[module] = _check_handlers(tree, _aliases(tree.body), file, findings)
            paths[module] = file
            imports[module] = list(_imports(tree, package))
        with warnings.catch_warnings():
            warnings.simplefilter("ignore", SyntaxWarning)
            architecture = inspect_project(root)["architecture"]
    except ValueError:
        return sorted(findings | {Broken("G108")})

    graph = TopologicalSorter()
    candidates = set(imports) | forbidden
    max_length = max(map(len, candidates), default=0)
    for source, references in imports.items():
        for module, member, line in references:
            target = f"{module}.{member}" if member else module
            prefixes = []
            prefix = ""
            for segment in target.split("."):
                prefix = f"{prefix}.{segment}" if prefix else segment
                if len(prefix) > max_length:
                    break
                if prefix in candidates:
                    prefixes.append(prefix)
            if forbidden.intersection(prefixes):
                findings.add(Broken("G107", paths[source], line))
            if member == "*":
                findings.add(Broken("G104", paths[source], line))
            if _crosses_boundary(source, module, member, units):
                findings.add(Broken("G106", paths[source], line))
            dependency = next((name for name in reversed(prefixes) if name in imports), source)
            if dependency != source:
                graph.add(source, dependency)
    try:
        graph.prepare()
    except CycleError as error:
        findings.update(Broken("G105", paths[module]) for module in error.args[1] if module in paths)
    if architecture["issues"]:
        findings.add(Broken("G105"))
    if files.skipped or files.filtered or not architecture["complete"]:
        findings.add(Broken("G108"))
    return sorted(findings)
