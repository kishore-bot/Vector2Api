"""make.py OUT [--features 60] [--seed 1] [--workers 8] [--port 8443] [--db-host DIR] [--pool 10]

Writes the app of the heavy test into the empty folder OUT: features in the layout of
`vector2 new feature`, five routes each, and `manifest.json` for the load client.
The same seed and number of features give the same app. No third-party package.
"""

import argparse
import json
import random
import sys
from pathlib import Path
from string import Template

sys.path.insert(0, str(Path(__file__).resolve().parent))
from templates import core, plain, relation, tool, variants  # noqa: E402

NOUNS = ("orders", "invoices", "parcels", "tickets", "assets", "quotes", "claims", "visits",
         "lessons", "bookings", "devices", "reports", "tasks", "notes", "shifts", "leads")
TENANTS = 10
PASSWORD = "heavy test only: a long pass phrase"
# Optional fields that some tables have more. The load client never sends them.
EXTRAS = (("note", "str"), ("priority", "int"), ("score", "float"), ("flagged", "bool"))
DEFAULTS = {"str": '""', "int": "0", "float": "0.0", "bool": "False"}


def plan(features: int, seed: int) -> list[dict]:
    """One entry for each feature. In each ten: the second has two tables and the third
    none, so there are as many tables as features from three features on."""
    chance = random.Random(seed)
    out, plains = [], 0
    for index in range(features):
        kind = {1: "relation", 2: "tool"}.get(index % 10, "plain")
        one = {"name": f"{chance.choice(NOUNS)}{index:03}", "kind": kind, "variant": "",
               "job": False, "event": False, "cached": False, "extras": []}
        if kind == "plain":
            one["variant"] = ("stats", "find", "export")[plains % 3]
            one["job"] = plains % 4 == 0
            one["event"] = plains % 4 == 1
            one["cached"] = plains % 2 == 0
            one["extras"] = [name for name, _ in chance.sample(EXTRAS, chance.randrange(3))]
            plains += 1
        out.append(one)
    return out


def tables(one: dict) -> list[str]:
    name = one["name"]
    return {"plain": [name], "relation": [name, f"{name}_lines"], "tool": []}[one["kind"]]


def fill(text: str, values: dict[str, str]) -> str:
    # Twice: a snippet of a variant has gaps of its own.
    for _ in range(2):
        text = Template(text).safe_substitute(values)
    return text


def plain_values(one: dict) -> dict[str, str]:
    found = {"stats": variants.STATS, "find": variants.FIND, "export": variants.EXPORT}[one["variant"]]
    values = {key: found.get(key, "") for key in
              ("dto_variant", "repo_variant", "service_variant", "unit_variant")}
    for key in ("repo_job", "service_job", "repo_event", "service_event", "event_class", "send"):
        values[key] = ""
    values["after_add"] = ""
    work = []
    for wanted, snippets in ((one["job"], variants.JOB), (one["event"], variants.EVENT)):
        if not wanted:
            continue
        for key, text in snippets.items():
            if key == "work_import":
                work.append(text)
            elif key == "after_add":
                values[key] += text
            else:
                values[key] = text
    extras = [(name, kind) for name, kind in EXTRAS if name in one["extras"]]
    values["extra_model"] = "".join(f"    {n}: {k} = {DEFAULTS[k]}\n" for n, k in extras)
    values["extra_new"] = "".join(f"    {n}: {k} = {DEFAULTS[k]}\n" for n, k in extras)
    values["extra_out"] = "".join(f"    {n}: {k}\n" for n, k in extras)
    values["extra_add"] = "".join(f", {n}=new.{n}" for n, _ in extras)
    values["cached"] = "@cached(seconds=$seconds)\n    " if one["cached"] else ""
    values["seconds"] = "5"

    words = {"add", "change", "db", "find", "page"}
    imports, unit_words = [], ["Created", "Range", "command", "query", "unit"]
    repo_dtos, service_dtos, unit_dtos = (["NewRow", "RowOut", "RowPage"] for _ in range(3))
    if one["cached"] or one["variant"] == "stats":
        words.add("cached")
    unit_imports = "from typing import Annotated\n"
    service_imports = ""
    if one["variant"] == "stats":
        words |= {"group", "desc"}
        service_dtos.append("BucketStats")
        unit_dtos.append("BucketStats")
    if one["variant"] == "find":
        words.add("optional")
        unit_words += ["Header", "Query"]
        service_dtos += ["RowFilter", "RowFound"]
        unit_dtos += ["RowFilter", "RowFound"]
    if one["variant"] == "export":
        unit_words.append("stream")
        unit_imports = "from collections.abc import AsyncIterator\n" + unit_imports
    if one["event"]:
        service_imports = "from dataclasses import dataclass\n"
        imports += ["Send", "event"]
    values["db_words"] = ", ".join(sorted(words))
    values["unit_words"] = ", ".join(unit_words)
    values["repo_dtos"] = ", ".join(repo_dtos)
    values["service_dtos"] = ", ".join(service_dtos)
    values["unit_dtos"] = ", ".join(unit_dtos)
    values["unit_imports"] = unit_imports
    values["service_imports"] = service_imports
    values["work_imports"] = (f"from vector2 import {', '.join(imports)}\n" if imports else "") + "".join(work)
    return values


def feature_files(one: dict) -> dict[str, str]:
    name = one["name"]
    upper = name.upper()
    values = {"name": name, "Name": name.capitalize(), "CODE": upper, "code": upper}
    module = {"plain": plain, "relation": relation, "tool": tool}[one["kind"]]
    files = dict(module.FILES)
    if one["kind"] == "plain":
        values |= plain_values(one)
        if one["variant"] == "stats":
            model = files["model.py"].replace(
                "from typing import Annotated\n",
                "from dataclasses import dataclass\nfrom typing import Annotated\n")
            model = model.replace("import Index, Model,", "import CountRows, Index, Model, Sum,")
            files["model.py"] = model + variants.STATS["model_variant"]
            files["repo.py"] = files["repo.py"].replace("import Row\n", "import Buckets, Row\n")
    files = {path: fill(text, values) for path, text in files.items()}
    if "model.py" in files:
        files["model.py"] = "from datetime import datetime\n" + files["model.py"] \
            if "from dataclasses" not in files["model.py"] else files["model.py"].replace(
                "from dataclasses import dataclass\n",
                "from dataclasses import dataclass\nfrom datetime import datetime\n")
    files["__init__.py"] = (
        f'"""The feature {name}. Others may import only `features.{name}.api`."""\n\n'
        f"from vector2 import Feature\n\n"
        f"from features.{name}.unit import {name.capitalize()}\n\n"
        f"{name} = Feature({name.capitalize()})\n")
    return files


def access(features: list[dict]) -> str:
    lines = ['"""The permissions of every feature and the two roles."""', "",
             "from vector2.roles import Can, Role", "", "", "class Perm(Can):"]
    for one in features:
        upper = one["name"].upper()
        lines.append(f'    {upper}_READ = "{one["name"]}:read"')
        lines.append(f'    {upper}_WRITE = "{one["name"]}:write"')
    reads = [f"Perm.{one['name'].upper()}_READ" for one in features]
    writes = [f"Perm.{one['name'].upper()}_WRITE" for one in features]
    for role, members in (("Viewer(Role)", reads), ("Clerk(Viewer)", writes)):
        lines += ["", "", f"class {role}:", "    can = ("]
        lines += [f"        {member}," for member in members]
        lines.append("    )")
    return "\n".join(lines) + "\n"


def app_files(features: list[dict], options: argparse.Namespace) -> dict[str, str]:
    imports = "\n".join(f"from features.{one['name']} import {one['name']}" for one in features)
    listed = "".join(f"    {one['name']},\n" for one in features)
    files = {
        "app.py": fill(core.APP, {"seed": str(options.seed), "imports": imports, "features": listed}),
        "vector.toml": fill(core.CONFIG, {
            "port": str(options.port), "workers": str(options.workers),
            "db_host": options.db_host, "pool": str(options.pool)}),
        "core/__init__.py": "",
        "core/access.py": access(features),
        "core/seed.py": fill(core.SEED, {"password": PASSWORD, "tenants": str(TENANTS)}),
        "features/__init__.py": "",
    }
    for one in features:
        for path, text in feature_files(one).items():
            files[f"features/{one['name']}/{path}"] = text
    manifest = {"seed": options.seed, "tenants": TENANTS, "password": PASSWORD,
                "routes": 5 * len(features), "tables": sum(len(tables(one)) for one in features),
                "features": features}
    files["manifest.json"] = json.dumps(manifest, indent=1) + "\n"
    return files


def parse(args: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("out", type=Path)
    parser.add_argument("--features", type=int, default=60)
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--workers", type=int, default=8)
    parser.add_argument("--port", type=int, default=8443)
    parser.add_argument("--db-host", default="127.0.0.1")
    parser.add_argument("--pool", type=int, default=10)
    options = parser.parse_args(args)
    if not 3 <= options.features <= 400:
        parser.error("--features is 3 to 400: below 3 a kind of feature is missing")
    return options


def write(options: argparse.Namespace) -> dict[str, str]:
    if options.out.exists() and any(options.out.iterdir()):
        raise SystemExit(f"make: {options.out} is not empty")
    files = app_files(plan(options.features, options.seed), options)
    for path, text in files.items():
        target = options.out / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(text, encoding="utf-8", newline="\n")
    return files


if __name__ == "__main__":
    made = write(parse(sys.argv[1:]))
    facts = json.loads(made["manifest.json"])
    print(f"{len(facts['features'])} features, {facts['routes']} routes, {facts['tables']} tables")
