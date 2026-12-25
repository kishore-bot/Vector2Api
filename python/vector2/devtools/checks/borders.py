"""Borders between features: the check behind `vector explain --borders` and `vector split`.

The check reads the imports of each feature (static, no app is loaded). Rules:

- Another feature may be used only through its `unit` and `schemas` files.
  Its other files (models, repo, events, jobs, helpers) are private.
- In the services shape, a feature may not import a feature of another service.
  It calls it through the generated client in `contracts/`.
- Two features that use each other form a cycle. The startup check (P08) refuses it.

Design: docs/project/design/02-project-shapes.md.
"""

import ast
import tomllib
from dataclasses import dataclass
from pathlib import Path

from vector2.devtools.scaffold.new import DEFAULT_SHAPE
from vector2.core.errors import CliError

# What another feature may import: its routes (unit) and what they take and return (schemas).
PUBLIC_FILES = frozenset({"unit", "schemas"})
# Folders that are not part of a feature's code.
SKIP_PARTS = frozenset({".venv", "__pycache__", "tests", "docs"})
ROUTE_MARKS = frozenset({"query", "command", "contract", "rag", "cag"})


@dataclass(frozen=True)
class Edge:
    """One import from a feature to another. `breaks` is "" when the border holds."""

    source: str
    target: str
    file: str
    line: int
    what: str
    breaks: str


def shape_of(folder: Path) -> str:
    """The shape in `folder/vector.toml`; modular when the project has none."""
    file = folder / "vector.toml"
    if not file.is_file():
        return DEFAULT_SHAPE
    try:
        data = tomllib.loads(file.read_text(encoding="utf-8"))
    except (tomllib.TOMLDecodeError, UnicodeDecodeError) as error:
        raise CliError(f"{file}: {error}") from error
    return str(data.get("shape", {}).get("kind", DEFAULT_SHAPE))


def features_of(folder: Path) -> dict[str, tuple[Path, str]]:
    """Feature name -> (its folder, its service folder name, or "" outside services)."""
    found: dict[str, tuple[Path, str]] = {}
    services = folder / "services"
    if services.is_dir():
        for service in sorted(services.iterdir()):
            for item in _feature_folders(service / "features"):
                found[item.name] = (item, service.name)
    for item in _feature_folders(folder / "features"):
        found.setdefault(item.name, (item, ""))
    return found


def _feature_folders(base: Path) -> list[Path]:
    if not base.is_dir():
        return []
    return [item for item in sorted(base.iterdir()) if (item / "unit.py").is_file()]


def edges_of(folder: Path) -> list[Edge]:
    """Every import between features in `folder`, with whether it breaks a border."""
    features = features_of(folder)
    shape = shape_of(folder)
    edges: list[Edge] = []
    for source, (home, service) in sorted(features.items()):
        for file in sorted(home.rglob("*.py")):
            if SKIP_PARTS & set(file.relative_to(home).parts):
                continue
            tree = _parse(file)
            for node in ast.walk(tree):
                for module, line in _modules_of(node):
                    edge = _judge(source, service, module, line, file, folder, features, shape)
                    if edge is not None:
                        edges.append(edge)
    return edges


def _parse(file: Path) -> ast.Module:
    try:
        return ast.parse(file.read_text(encoding="utf-8"), filename=str(file))
    except SyntaxError as error:
        raise CliError(f"{file}: {error.msg} on line {error.lineno}") from error


def _modules_of(node: ast.AST) -> list[tuple[str, int]]:
    if isinstance(node, ast.Import):
        return [(alias.name, node.lineno) for alias in node.names]
    if isinstance(node, ast.ImportFrom) and node.level == 0 and node.module:
        # `from features.payments import unit` imports the file `features.payments.unit`.
        if node.module.count(".") == 1 and node.module.startswith("features."):
            return [(f"{node.module}.{alias.name}", node.lineno) for alias in node.names]
        return [(node.module, node.lineno)]
    return []


def _judge(source, service, module, line, file, folder, features, shape) -> Edge | None:
    parts = module.split(".")
    if parts[0] == "contracts" and len(parts) >= 2:
        # A generated client: the way one service calls another.
        target = parts[1].removesuffix("_client")
        if target not in features or target == source:
            return None
        return Edge(source, target, _where(file, folder), line, module, "")
    if parts[0] != "features" or len(parts) < 2 or parts[1] not in features or parts[1] == source:
        return None
    target = parts[1]
    target_home, target_service = features[target]
    breaks = ""
    if shape == "services" and target_service != service:
        breaks = f"{target} lives in service {target_service}; call it through contracts/{target}_client.py"
    elif len(parts) >= 3 and parts[2] not in PUBLIC_FILES and (target_home / f"{parts[2]}.py").is_file():
        breaks = f"{parts[2]} is private to {target}; use its unit or schemas"
    return Edge(source, target, _where(file, folder), line, module, breaks)


def _where(file: Path, folder: Path) -> str:
    return file.relative_to(folder).as_posix()


def cycles_of(edges: list[Edge]) -> list[list[str]]:
    """Groups of features that reach each other, each sorted. Found with Tarjan's method."""
    graph: dict[str, set[str]] = {}
    for edge in edges:
        graph.setdefault(edge.source, set()).add(edge.target)
        graph.setdefault(edge.target, set())
    index: dict[str, int] = {}
    low: dict[str, int] = {}
    stack: list[str] = []
    on_stack: set[str] = set()
    groups: list[list[str]] = []
    counter = [0]

    def visit(node: str) -> None:
        index[node] = low[node] = counter[0]
        counter[0] += 1
        stack.append(node)
        on_stack.add(node)
        for other in sorted(graph[node]):
            if other not in index:
                visit(other)
                low[node] = min(low[node], low[other])
            elif other in on_stack:
                low[node] = min(low[node], index[other])
        if low[node] == index[node]:
            group = []
            while True:
                member = stack.pop()
                on_stack.discard(member)
                group.append(member)
                if member == node:
                    break
            if len(group) > 1:
                groups.append(sorted(group))

    for node in sorted(graph):
        if node not in index:
            visit(node)
    return sorted(groups)


def borders_report(folder: Path) -> tuple[str, int]:
    """The text of `vector explain --borders`, and how many problems it found."""
    shape = shape_of(folder)
    features = features_of(folder)
    edges = edges_of(folder)
    cycles = cycles_of(edges)
    lines = [f"BORDERS of {folder.resolve().name} (shape {shape})"]
    if not features:
        lines.append("  no features found: a feature is a folder with a unit.py in features/")
    for edge in edges:
        verdict = "ok" if not edge.breaks else f"BREAKS: {edge.breaks}"
        lines.append(f"  {edge.source} -> {edge.target}  {edge.what}  {verdict}  ({edge.file}:{edge.line})")
    for group in cycles:
        lines.append(f"  CYCLE: {', '.join(group)} use each other. Break one of the calls.")
    broken = [edge for edge in edges if edge.breaks]
    lines.append(f"{len(broken)} border problem(s), {len(cycles)} cycle(s)")
    return "\n".join(lines), len(broken) + len(cycles)


def split_plan(feature: str, folder: Path) -> tuple[str, bool]:
    """The plan for `vector split <feature>`: what would move. Writes nothing.
    Returns the text and whether the split is blocked."""
    features = features_of(folder)
    if feature not in features:
        known = ", ".join(sorted(features)) or "none"
        raise CliError(f"no feature {feature!r} here. Features: {known}. Nothing was changed")
    home, service = features[feature]
    if service:
        raise CliError(f"{feature} is already its own service ({service}). Nothing was changed")
    edges = edges_of(folder)
    problems = [edge for edge in edges if feature in (edge.source, edge.target) and edge.breaks]
    cycles = [group for group in cycles_of(edges) if feature in group]
    calls = sorted({edge.target for edge in edges if edge.source == feature})
    callers = sorted({edge.source for edge in edges if edge.target == feature})
    tables = _tables(home / "models.py")
    routes = _routes(home / "unit.py", feature)
    lines = [
        f"SPLIT PLAN for {feature} (shape {shape_of(folder)}). Nothing is changed.",
        f"Tables it owns: {', '.join(tables) or 'none'}",
        f"Routes other services would call: {', '.join(routes) or 'none'}",
        f"Calls other features (become generated client calls): {', '.join(calls) or 'none'}",
        f"Called by: {', '.join(callers) or 'none'}",
    ]
    if problems:
        lines.append("Border problems that block the split:")
        lines += [f"  {edge.file}:{edge.line}  {edge.breaks}" for edge in problems]
    lines.append("Cycles that block the split: " + ("; ".join(", ".join(g) for g in cycles) or "none"))
    lines += [
        "Steps for review:",
        f"  1. Copy features/{feature} to services/{feature} with its own app.py and vector.toml.",
        f"  2. Give services/{feature} its own database or schema, and plan the move of its tables.",
        f"  3. Generate contracts/{feature}_client.py and point the callers at it.",
        "  4. Remove the old folder after the tests pass in both places.",
        "Not done by this command: no file is moved, no data is copied, no migration is written.",
    ]
    blocked = bool(problems or cycles)
    lines.append("Status: BLOCKED. Fix the border problems first." if blocked else "Status: ready for review.")
    return "\n".join(lines), blocked


def _tables(file: Path) -> list[str]:
    if not file.is_file():
        return []
    return [
        node.name
        for node in _parse(file).body
        if isinstance(node, ast.ClassDef) and any(isinstance(base, ast.Name) and base.id == "Model" for base in node.bases)
    ]


def _routes(file: Path, feature: str) -> list[str]:
    if not file.is_file():
        return []
    found = []
    for node in _parse(file).body:
        if not isinstance(node, ast.ClassDef) or not _is_unit(node):
            continue
        for item in node.body:
            if not isinstance(item, ast.AsyncFunctionDef | ast.FunctionDef):
                continue
            for decorator in item.decorator_list:
                name = decorator.func if isinstance(decorator, ast.Call) else decorator
                if isinstance(name, ast.Name) and name.id in ROUTE_MARKS:
                    found.append(f"{node.name}.{item.name} ({name.id})")
    return found


def _is_unit(node: ast.ClassDef) -> bool:
    return any(isinstance(d, ast.Name) and d.id == "unit" for d in node.decorator_list)
