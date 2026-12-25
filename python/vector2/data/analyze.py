"""Read-only diagnostics for compiled page queries and visible PostgreSQL tables."""

import ast
import inspect
import textwrap

from vector2.core.errors import CliError, DatabaseError
from vector2.data.model import meta_of
from vector2.data.page import plan_page
from vector2.data.select import Column, Select


def _unbounded(fn):
    """Flag only direct ORM expressions. A variable may already contain a limit."""
    try:
        source = inspect.getsource(fn)
        if len(source) > 65536:
            return False
        tree = ast.parse(textwrap.dedent(source))
    except (TypeError, OSError, SyntaxError, RecursionError):
        return False
    for node in ast.walk(tree):
        if not isinstance(node, ast.Call) or not node.args:
            continue
        if not isinstance(node.func, ast.Attribute) or node.func.attr != "all":
            continue
        owner = node.func.value
        if getattr(owner, "attr", None) != "db" and getattr(owner, "id", None) != "db":
            continue
        arg = node.args[0]
        if isinstance(arg, ast.Name) and arg.id[:1].isupper():
            return True
        while isinstance(arg, ast.Call) and isinstance(arg.func, ast.Attribute):
            if arg.func.attr == "limit":
                break
            arg = arg.func.value
        if isinstance(arg, ast.Call) and getattr(arg.func, "id", None) in ("query", "Select"):
            return True
    return False


async def _explain(db, op, select):
    # Rebuild the base shape from the declared page. Neither a command line string
    # nor a modified statement in the operation list may become executable SQL.
    page = plan_page(select, op.name, op.public)
    sql = page.statements[0]
    if sql != op.page.statements[0] or len(sql) > 65536 or len(page.values) > 4096:
        raise CliError("page shape has changed or is too large. Rebuild or simplify the page")
    values = list(page.values)
    for at in page.tenant_at:
        values[at] = "vector_explain"
    values.append(page.size + 1)
    try:
        rows, _ = await db._run("EXPLAIN (FORMAT JSON) " + sql, values)
    except DatabaseError:
        raise CliError(f"cannot plan {op.name}. Check migrations and database permissions") from None
    # PostgreSQL includes constants in filters and index conditions. Only expose
    # planner-generated node names and numeric estimates, including child plans.
    root = rows[0]["QUERY PLAN"][0]["Plan"]
    pending = [(root, 0)]
    lines = []
    while pending:
        node, depth = pending.pop()
        if len(lines) >= 256 or depth > 32 or len(node.get("Plans", ())) > 256:
            raise CliError("query plan too large. Simplify the page or its underlying view")
        kind = node["Node Type"]
        warning = " (sequential scan)" if kind == "Seq Scan" else ""
        lines.append(f"{'  '*depth}{kind}{warning}  estimated rows {node['Plan Rows']}, cost {node['Total Cost']}")
        pending.extend((child, depth + 1) for child in reversed(node.get("Plans", ())))
    return lines


_STATS = """
SELECT relname::text AS table_name, seq_scan, coalesce(idx_scan, 0) AS idx_scan
FROM pg_stat_user_tables WHERE schemaname = 'public'
ORDER BY seq_scan DESC, relname LIMIT 257
"""

# An index with the column only in INCLUDE or behind a different leading
# column does not provide the same lookup. Partial indexes need manual review.
_INDEXES = """
SELECT t.relname::text AS table_name, a.attname::text AS column_name,
       EXISTS (SELECT FROM pg_constraint c
               WHERE c.conrelid=t.oid AND c.contype='f' AND a.attnum=ANY(c.conkey)) AS fk,
       EXISTS (SELECT FROM pg_index i WHERE i.indrelid=t.oid AND i.indkey[0]=a.attnum
               AND i.indisvalid AND i.indisready AND i.indpred IS NULL) AS indexed
FROM pg_class t JOIN pg_attribute a ON a.attrelid=t.oid
WHERE t.relnamespace='public'::regnamespace AND t.relkind IN ('r','p')
  AND a.attnum>0 AND NOT a.attisdropped
ORDER BY t.relname, a.attnum LIMIT 8193
"""


async def analyze(db, app, operation: str | None = None) -> str:
    """Explain one declared page or report base shapes and catalog observations."""
    if len(app._operations) > 256 or len(app._graph.units) > 256:
        raise CliError("too many routes for analysis. Limit the app to 256 routes and units")
    units = {unit.__name__: unit for unit in app._graph.units}
    lines = []
    shapes = {}
    lookups = set()
    for op in app._operations:
        if operation is not None and op.name != operation:
            continue
        unit, _, method = op.name.partition(".")
        member = inspect.getattr_static(units[unit], method)
        if op.page is None:
            if op.row is None and operation is None and _unbounded(member):
                lines.append(f"Unbounded read in {op.name}. Add .limit() or use a page")
            continue
        if not isinstance(member, Select):
            raise CliError("invalid native page. Check the unit declaration")
        table = meta_of(member.model).table
        lines.append(f"{op.name} on {table} (base page, no cursor or optional filters)")
        lines.extend(await _explain(db, op, member))
        if operation is not None:
            return "\n".join(lines)
        shape = op.page.statements[0]
        other = shapes.setdefault(shape, op.name)
        if other != op.name:
            lines.append(f"Duplicate query shape in {other} and {op.name}")
        lookups.update((table, f.name) for f in member.filters if isinstance(f.by, Column))
        for condition in member.conditions:
            lookups.update((table, col.name) for col in condition.columns())
    if operation is not None:
        raise CliError("choose an existing native page by Unit.name. Python handlers cannot be explained")
    rows, _ = await db._run(_STATS, [])
    lines.append("PostgreSQL table scans since statistics reset")
    for row in rows[:256]:
        lines.append(f"{row['table_name']}  sequential scans {row['seq_scan']}, index scans {row['idx_scan']}")
    if len(rows) > 256:
        lines.append("Only the first 256 tables are shown")
    columns, _ = await db._run(_INDEXES, [])
    if len(columns) > 8192:
        raise CliError("too many columns for index analysis. Limit the schema to 8192 columns")
    for column in columns:
        key = column["table_name"], column["column_name"]
        if not column["indexed"] and (column["fk"] or key in lookups):
            lines.append(f"Missing index on {key[0]}.{key[1]}. Review a leading index for this lookup")
    return "\n".join(lines)
