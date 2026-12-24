"""MongoDB aggregation for a validated relation view."""

from typing import Any

from vector2.data.model import Meta
from vector2.data.port import codec
from vector2.data.port.load import same_tenant
from vector2.data.port.mongo import build_filter
from vector2.data.view import Count, Through, View, _Part

type Stage = dict[str, Any]


def _match(meta: Meta, tenant: str | None, equality: list[tuple[str, str]]) -> Stage:
    clauses = [build_filter(meta, tenant if meta.tenant_name else None), *({"$expr": {"$eq": [a, b]}} for a, b in equality)]
    return {"$match": {"$and": [clause for clause in clauses if clause]}}


def _lookup(root: Meta, part: _Part, index: int, tenant: str | None) -> Stage:
    relation = part.relation
    assert relation is not None
    source = part.link or part.rows
    assert source is not None
    variables = {"key": f"$root.{root.key.name}"}
    equality = [(f"${relation.ref.name}", "$$key")]
    if same_tenant(root, source):
        variables["parent_tenant"] = f"$root.{root.tenant_name}"
        equality.append((f"${source.tenant_name}", "$$parent_tenant"))
    stages = [_match(source, tenant, equality)]
    if isinstance(relation, Through):
        target = part.rows
        assert target is not None
        target_vars = {"link_key": f"${relation.to.name}"}
        equality = [(f"${target.key.name}", "$$link_key")]
        if same_tenant(source, target):
            target_vars["link_tenant"] = f"${source.tenant_name}"
            equality.append((f"${target.tenant_name}", "$$link_tenant"))
        target_match = _match(target, tenant, equality)
        stages += [
            {"$replaceWith": {"link": "$$ROOT"}},
            {"$lookup": {
                "from": target.table,
                "let": {name: f"$link.{variable[1:]}" for name, variable in target_vars.items()},
                "pipeline": [target_match], "as": "row",
            }},
            {"$unwind": "$row"},
            {"$group": {"_id": f"$row.{target.key.name}", "row": {"$first": "$row"}}},
            {"$replaceWith": "$row"},
        ]
    if isinstance(relation, Count):
        stages.append({"$count": "count"})
    else:
        order = {sort.column.name: -1 if sort.down else 1 for sort in part.sorts}
        selected = {name: f"${name}" for name in part.columns}
        stages += [
            {"$sort": order},
            {"$limit": part.most + 1},
            {"$replaceWith": selected or {"$literal": {}}},
        ]
    return {"$lookup": {"from": source.table, "let": variables, "pipeline": stages, "as": f"r{index}"}}


def pipeline(view: View, key: object) -> list[Stage]:
    root = view.root
    tenant = view.caller_tenant()
    filters = build_filter(root, tenant if root.tenant_name else None)
    key_match = {root.key.name: {"$eq": codec.to_sql(root.key.sql_type, key, "mongo")}}
    root_columns = {root.key.name}
    if root.tenant_name:
        root_columns.add(root.tenant_name)
    root_columns.update(part.name for part in view.parts if part.relation is None)
    stages = [
        {"$match": {"$and": [filters, key_match]} if filters else key_match},
        {"$limit": 1},
        {"$project": {"root": {name: f"${name}" for name in sorted(root_columns)}, "_id": 0}},
    ]
    for index, part in enumerate(view.parts):
        if part.relation is not None:
            stages.append(_lookup(root, part, index, tenant))
    return stages


def result(view: View, row: dict[str, Any] | None) -> dict[str, Any] | None:
    if row is not None:
        for index, part in enumerate(view.parts):
            if isinstance(part.relation, Count):
                name = f"r{index}"
                row[name] = row[name][0]["count"] if row[name] else 0
    return row
