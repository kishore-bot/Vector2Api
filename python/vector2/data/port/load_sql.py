"""Render a relation view as one SQL statement on SQLite and MySQL."""

import json
from typing import Any

from vector2.data.model import Meta, quoted as q
from vector2.data.port import codec
from vector2.data.port.load import same_tenant
from vector2.data.select import Place
from vector2.data.soft import hides_deleted
from vector2.data.view import Count, Through, View, _Part


def _visible(meta: Meta, alias: str, tenant: str | None, place: Place) -> list[str]:
    checks = []
    if tenant is not None and meta.tenant_name:
        checks.append(f"{alias}.{q(meta.tenant_name)} = {place(tenant)}")
    if meta.soft_name and hides_deleted():
        checks.append(f"{alias}.{q(meta.soft_name)} IS NULL")
    return checks


def _tenant_match(left: Meta, one: str, right: Meta, other: str) -> list[str]:
    if same_tenant(left, right):
        return [f"{one}.{q(left.tenant_name)} = {other}.{q(right.tenant_name)}"]
    return []


def _relation(root: Meta, part: _Part, tenant: str | None, place: Place) -> tuple[Meta, str]:
    relation = part.relation
    assert relation is not None
    target = part.link if isinstance(relation, Count) else part.rows
    assert target is not None
    checks = _visible(target, "c", tenant, place)
    if isinstance(relation, Through):
        link = part.link
        assert link is not None
        link_checks = [
            f"j.{q(relation.ref.name)} = p.{q(root.key.name)}",
            f"j.{q(relation.to.name)} = c.{q(target.key.name)}",
            *_visible(link, "j", tenant, place),
            *_tenant_match(link, "j", root, "p"),
            *_tenant_match(link, "j", target, "c"),
        ]
        checks.append(f"EXISTS (SELECT 1 FROM {q(link.table)} AS j WHERE {' AND '.join(link_checks)})")
    else:
        checks.append(f"c.{q(relation.ref.name)} = p.{q(root.key.name)}")
        checks += _tenant_match(target, "c", root, "p")
    return target, " AND ".join(checks)


def _order(meta: Meta, part: _Part, style: str) -> str:
    fields = []
    for sort in part.sorts:
        name = sort.column.name
        value = f"c.{q(name)}"
        if meta.columns[name].sql_type == "numeric" and style == "sqlite":
            value = f"vector2_sort({value})"
        fields.append(f"{value} {'DESC' if sort.down else 'ASC'}")
    return ", ".join(fields)


def _object(meta: Meta, names: tuple[str, ...], alias: str, style: str) -> str:
    args = []
    for name in names:
        expression = f"{alias}.{q(name)}"
        if style == "mysql" and meta.columns[name].sql_type == "numeric":
            expression = f"CAST({expression} AS CHAR)"
        elif style == "sqlite" and meta.columns[name].sql_type == "double precision":
            # JSON_OBJECT of an older SQLite (3.46 for one) writes 15 digits. As text, 17 digits give
            # the same float back. PRINTF writes NULL as 0, so NULL stays outside.
            expression = f"CASE WHEN {expression} IS NOT NULL THEN PRINTF('%!.17g', {expression}) END"
        args.extend((f"'{name}'", expression))
    # SQLite limits function arguments. Keep one object equivalent for wide
    # projections as well, using disjoint keys to avoid overwriting values.
    if len(args) <= 100 or style == "mysql":
        return f"JSON_OBJECT({', '.join(args)})"
    parts = [f"JSON_OBJECT({', '.join(args[i:i + 100])})" for i in range(0, len(args), 100)]
    # json_patch would remove keys carrying SQL NULL; reading an absent key
    # has the same meaning as a null column in the view.
    result = parts[0]
    for part in parts[1:]:
        result = f"JSON_PATCH({result}, {part})"
    return result


def statement(view: View, key: object, place: Place, style: str) -> str:
    """Read numbered JSON records without multiplying independent relations."""
    root = view.root
    tenant = view.caller_tenant()
    tables = {meta.table.lower() for meta in view.metas}
    cte = "_vector2_parent"
    while cte in tables:
        cte += "_"
    bound = codec.to_sql(root.key.sql_type, key, style)
    where = [f"p.{q(root.key.name)} = {place(bound)}", *_visible(root, "p", tenant, place)]
    parent = f"WITH {q(cte)} AS (SELECT p.* FROM {q(root.table)} AS p WHERE {' AND '.join(where)} LIMIT 1)"
    names = tuple(part.name for part in view.parts if part.relation is None)
    branches = [f"SELECT -1 AS part, 0 AS ordinal, {_object(root, names, 'p', style)} AS payload FROM {q(cte)} AS p"]
    for index, part in enumerate(view.parts):
        if part.relation is None:
            continue
        meta, checks = _relation(root, part, tenant, place)
        base = f"FROM {q(cte)} AS p CROSS JOIN {q(meta.table)} AS c WHERE {checks}"
        if isinstance(part.relation, Count):
            branches.append(f"SELECT {index} AS part, 0 AS ordinal, JSON_OBJECT('count', COUNT(*)) AS payload {base}")
            continue
        value = _object(meta, part.columns, "c", style)
        order = _order(meta, part, style)
        branches.append(
            f"SELECT {index} AS part, s.ordinal, s.payload FROM "
            f"(SELECT ROW_NUMBER() OVER (ORDER BY {order}) AS ordinal, {value} AS payload "
            f"{base} ORDER BY ordinal LIMIT {part.most + 1}) AS s"
        )
    return f"{parent} {' UNION ALL '.join(branches)} ORDER BY part, ordinal"


def result(view: View, rows: list[dict[str, Any]]) -> dict[str, Any] | None:
    if not rows or rows[0]["part"] != -1:
        return None
    found = {"root": json.loads(rows[0]["payload"])}
    counts = {index for index, part in enumerate(view.parts) if isinstance(part.relation, Count)}
    for index, part in enumerate(view.parts):
        if part.relation is not None:
            found[f"r{index}"] = 0 if index in counts else []
    for row in rows[1:]:
        index = row["part"]
        tag = f"r{index}"
        payload = json.loads(row["payload"])
        if index in counts:
            found[tag] = payload["count"]
        else:
            found[tag].append(payload)
    return found
