"""Neo4j relation views using the edges managed by each model Ref."""

from vector2.data.model import Meta
from vector2.data.port.load import same_tenant
from vector2.data.port.neo4j import Neo4jPort, _Params, q, sort_name
from vector2.data.view import Count, Through, View, _Part


def _tenant_match(left: Meta, one: str, right: Meta, other: str) -> list[str]:
    if same_tenant(left, right):
        return [f"{one}.{q(left.tenant_name)} = {other}.{q(right.tenant_name)}"]
    return []


def _where(clauses: list[str]) -> str:
    return " WHERE " + " AND ".join(clauses) if clauses else ""


def _order(meta: Meta, part: _Part) -> str:
    fields = []
    for sort in part.sorts:
        name = sort.column.name
        if meta.columns[name].sql_type == "numeric":
            name = sort_name(name)
        fields.append(f"c.{q(name)} {'DESC' if sort.down else 'ASC'}")
    return ", ".join(fields)


def _map(alias: str, names: tuple[str, ...]) -> str:
    return alias + " {" + ", ".join(f".{q(name)}" for name in names) + "}"


def statement(db: Neo4jPort, view: View, key: object, params: _Params) -> str:
    root = view.root
    tenant = view.caller_tenant()
    clauses = [db._key_clause(root, "p", key, params), *db._where(root, "p", tenant, params)]
    fragments = [f"MATCH (p:{q(root.table)}){_where(clauses)}", "WITH p LIMIT 1"]
    names = tuple(part.name for part in view.parts if part.relation is None)
    results = [f"{_map('p', names)} AS root"]
    for index, part in enumerate(view.parts):
        relation = part.relation
        if relation is None:
            continue
        target = part.link if isinstance(relation, Count) else part.rows
        assert target is not None
        checks = db._where(target, "c", tenant, params)
        edge = q(relation.ref.name.upper())
        if isinstance(relation, Through):
            link = part.link
            assert link is not None
            other = q(relation.to.name.upper())
            path = f"(j:{q(link.table)})-[:{edge}]->(p), (j)-[:{other}]->(c:{q(target.table)})"
            checks += [
                f"j.{q(relation.ref.name)} = p.{q(root.key.name)}",
                f"j.{q(relation.to.name)} = c.{q(target.key.name)}",
                *db._where(link, "j", tenant, params),
                *_tenant_match(link, "j", root, "p"),
                *_tenant_match(link, "j", target, "c"),
            ]
        else:
            path = f"(c:{q(target.table)})-[:{edge}]->(p)"
            checks += [f"c.{q(relation.ref.name)} = p.{q(root.key.name)}", *_tenant_match(target, "c", root, "p")]
        name = f"r{index}"
        fragments += ["CALL {", "WITH p", f"MATCH {path}{_where(checks)}"]
        if isinstance(relation, Count):
            fragments.append(f"RETURN count(DISTINCT c) AS {name}")
        else:
            fragments.append(
                f"WITH DISTINCT c ORDER BY {_order(target, part)} LIMIT {part.most + 1} "
                f"RETURN collect({_map('c', part.columns)}) AS {name}"
            )
        fragments.append("}")
        results.append(name)
    fragments.append(f"RETURN {', '.join(results)}")
    return " ".join(fragments)
