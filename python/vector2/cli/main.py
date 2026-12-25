"""The `vector` command."""

import argparse
import getpass
import json
import os
import sys
import time
from pathlib import Path

from vector2.config import settings as settings_file
from vector2.cli.call import call, summarize_durations
from vector2.api.certificate import dev_certificate, trusted_for
from vector2.devtools.checks.check import Finding, check_unit
from vector2.cli import database, native_build, release
from vector2.devtools.guard.policy import LEVELS, ROLES, Policy
from vector2.config.settings import FLAVOR_VARIABLE, FLAVORS
from vector2.cli.dev import develop
from vector2.api.docs import docs_path, is_outdated, write_docs
from vector2.cli.doctor import any_failed, diagnose, report
from vector2.core.errors import CliError, StartupError
from vector2.api.explain import app_info, explain, operation_info, render_operation
from vector2.api.load import folder_of, load_app
from vector2.devtools.scaffold.new import DEFAULT_SHAPE, SHAPES, class_name, new_project, new_unit
from vector2.cli.shapes import FEATURE, services_project
from vector2.devtools.scaffold.addons import add_addons, remove_addons, write_changes
from vector2.devtools.checks.borders import borders_report, split_plan
from vector2.config.vault import Vault
from vector2.cli.venv import make_venv


def main(argv: list[str] | None = None) -> int:
    """Run `vector` with `argv` (defaults to sys.argv). Returns an exit code."""
    parser = argparse.ArgumentParser(prog="vector")
    subparsers = parser.add_subparsers(dest="command", required=True)
    database.register(subparsers)
    release.register(subparsers)
    native_build.register(subparsers)
    ai = subparsers.add_parser("ai", help="Review the model gateway ledger migration, or run AI evals")
    ai.add_argument("action", choices=("schema", "upgrade", "eval", "usage"),
                    help="Print the ledger SQL (fresh or the v1 upgrade), score recorded AI cases, or report usage")
    ai.add_argument("path", nargs="?", help="For eval: the case file (JSON)")
    ai.add_argument("--baseline", help="For eval: a saved JSON report to compare against")
    ai.add_argument("--threshold", type=float, default=0.9, help="For eval: minimum pass rate (default 0.9)")
    ai.add_argument("--tolerance", type=float, default=0.0, help="For eval: allowed drop below the baseline")
    ai.add_argument("--app", default="app.py", help="For usage: file or module with the app")
    ai.add_argument("--tenant", help="For usage: the tenant to report (required)")
    ai.add_argument("--days", type=int, default=30, help="For usage: days ending today, or --end (default 30)")
    ai.add_argument("--start", help="For usage: first day, YYYY-MM-DD")
    ai.add_argument("--end", help="For usage: last day, YYYY-MM-DD (default today)")
    ai.add_argument("--json", action="store_true", help="For usage: print JSON")
    rag = subparsers.add_parser("rag", help="Review the tenant-scoped retrieval migration")
    rag.add_argument("action", choices=("schema", "upgrade"), help="Print the fresh or v1 upgrade SQL")
    from vector2.cli.jobs import register as register_jobs
    register_jobs(subparsers)
    from vector2.cli import connect as connect_cli
    connect_cli.register(subparsers)
    from vector2.cli.test_command import register as register_tests
    register_tests(subparsers)
    dashboard = subparsers.add_parser("dashboard", help="View local Pulse metrics and traces")
    dashboard.add_argument("--once", action="store_true", help="Print one screen without opening the terminal UI")
    dashboard.add_argument("--view", choices=("runtime", "traces", "deps", "database", "security"),
                           default="runtime")
    dashboard.add_argument("--width", type=int, default=100, metavar="COLS")
    dashboard.add_argument("--height", type=int, default=25, metavar="ROWS")
    graph = subparsers.add_parser("graph", help="Print static dependency or operation declarations")
    graph.add_argument("kind", choices=("deps", "routes"))
    profile = subparsers.add_parser("profile", help="Profile a local development worker")
    profile.add_argument("mode", choices=("cpu", "memory", "concurrency", "io"))
    profile.add_argument("target", nargs="?", default="app.py")
    profile.add_argument("--seconds", type=int, default=10, metavar="SECONDS")
    profile.add_argument("--port", type=int, default=0, metavar="PORT")
    profile.add_argument("--output", type=Path, metavar="HTML")
    pulse = subparsers.add_parser("pulse", help="Read recent local execution records as JSON")
    pulse.add_argument("--limit", type=int, choices=range(1, 1001), metavar="COUNT", default=100)
    pulse.add_argument("--route", metavar="PATH", help="only the records of one route, for example /orders/{id}")
    pulse.add_argument("--follow", action="store_true",
                       help="print one JSON line a second: live worker samples and the new records")
    agent = subparsers.add_parser("agent", help="Connect a local coding client to Vector")
    agent_commands = agent.add_subparsers(dest="action", required=True)
    setup = agent_commands.add_parser("setup", allow_abbrev=False, help="Configure project MCP, instructions and hooks")
    hook = agent_commands.add_parser("hook", allow_abbrev=False, help="Run a client Guard hook")
    for command in (setup, hook):
        command.add_argument("client", choices=("claude", "codex", "copilot"))
    hook.add_argument("--pre", action="store_true", help="Check a tool request before it executes")
    setup.add_argument("--dry-run", action="store_true", help="Show changes without writing files or starting MCP")
    change_propose = agent_commands.add_parser("propose", allow_abbrev=False, help="Stage a reviewed change from a JSON file")
    change_propose.add_argument("file", type=Path, metavar="FILE")
    agent_commands.add_parser("list", allow_abbrev=False, help="List proposed changes and their checks")
    for name, help_text in (("apply", "Apply one proposal after you type APPROVE at the terminal"),
                            ("reject", "Reject one pending proposal")):
        change = agent_commands.add_parser(name, allow_abbrev=False, help=help_text)
        change.add_argument("id", metavar="ID")
    task = agent_commands.add_parser("task", allow_abbrev=False, help="Limit the files that the agent may change")
    steps = task.add_subparsers(dest="step", required=True)
    begin = steps.add_parser("start", allow_abbrev=False, help="Begin a task after you type APPROVE")
    begin.add_argument("name")
    begin.add_argument("--allow", action="append", required=True, metavar="PATH", help="A file or folder it may change")
    steps.add_parser("show", allow_abbrev=False, help="The task, and files that were changed outside of it")
    steps.add_parser("end", allow_abbrev=False, help="End the task after you type APPROVE")
    decision = subparsers.add_parser("decision", help="Why the code is as it is, for people and coding agents")
    steps = decision.add_subparsers(dest="step", required=True)
    add = steps.add_parser("add", allow_abbrev=False, help="Write a decision or a lesson to docs/decisions")
    add.add_argument("title")
    add.add_argument("--why", required=True)
    add.add_argument("--kind", choices=("decision", "lesson"), default="decision")
    add.add_argument("--about", action="append", default=[], metavar="NAME", help="For example features.orders.unit.Orders")
    add.add_argument("--replaces", default="", metavar="ID")
    steps.add_parser("list", allow_abbrev=False, help="All decisions, and the code that changed since")
    steps.add_parser("confirm", allow_abbrev=False, help="A stale decision is still right").add_argument("id", metavar="ID")
    mcp = subparsers.add_parser("mcp", allow_abbrev=False,
                                help="Serve the current project to a local MCP client over stdio")
    guard = subparsers.add_parser("guard", help="Review agent permissions, project checks and activity")
    actions = guard.add_subparsers(dest="stage", required=True)
    for stage in ("live", "preview", "activity"):
        actions.add_parser(stage, allow_abbrev=False)
    task = actions.add_parser("task", allow_abbrev=False, help="Check and run trusted snapshot tests")
    task.add_argument("--approve-action", help=argparse.SUPPRESS)  # refused: approvals come from `guard grant`
    actions.add_parser("approve", allow_abbrev=False).add_argument("digest")
    grant = actions.add_parser("grant", allow_abbrev=False,
                               help="List pending actions, or grant one after you type APPROVE at the terminal")
    grant.add_argument("digest", nargs="?", metavar="DIGEST")
    pre = actions.add_parser("pre", allow_abbrev=False)
    pre.add_argument("tool")
    for field in ("unit", "contract", "name"):
        pre.add_argument("--" + field)
    mcp.add_argument("--approve-action", help=argparse.SUPPRESS)  # refused: approvals come from `guard grant`
    mcp.add_argument("--app", default="app.py", help="Trusted local app with the selected operation declarations")
    mcp.add_argument("--expose", action="append", default=[], metavar="UNIT.METHOD")
    mcp.add_argument("--app-origin", help="HTTPS loopback origin of the running app")
    mcp.add_argument("--app-ca", help="PEM certificate for the app server")
    for command in (mcp, pre, setup):
        command.add_argument("--role", choices=ROLES, default="coding", help="Agent role (default coding)")
        command.add_argument("--level", choices=LEVELS, help="Access ceiling (default read, execute with runner flags)")
        command.add_argument("--allow-tests", action="store_true", help="Allow running this trusted project's tests")
        command.add_argument("--allow-db-doctor", action="store_true", help="Allow loading the app for dev database diagnostics")
    subparsers.add_parser("audit", help="Check public uv.lock and Cargo.lock packages online with OSV")
    new_parser = subparsers.add_parser("new", help="Make a project with its .venv and docs")
    new_parser.add_argument("name")
    new_parser.add_argument("--no-venv", action="store_true", help="only write the files")
    new_parser.add_argument("--docker", action="store_true", help="also write a Dockerfile and .dockerignore")
    new_parser.add_argument("--shape", choices=SHAPES, default=DEFAULT_SHAPE,
                            help=f"monolith, modular or services (default {DEFAULT_SHAPE})")
    add_parser = subparsers.add_parser("add", help="Add an add-on: its extra in pyproject.toml and a block in vector.toml")
    add_parser.add_argument("names", nargs="+", metavar="addon", help="for example grpc or graphql")
    add_parser.add_argument("--dry-run", action="store_true", help="show the changes, write nothing")
    remove_parser = subparsers.add_parser("remove", help="Remove an add-on that no code uses")
    remove_parser.add_argument("names", nargs="+", metavar="addon")
    remove_parser.add_argument("--dry-run", action="store_true", help="show the changes, write nothing")
    split_parser = subparsers.add_parser("split", help="Plan moving a feature into its own service. Writes nothing")
    split_parser.add_argument("feature")
    join_parser = subparsers.add_parser("join", help="Plan moving a service back into the monolith")
    join_parser.add_argument("service")
    generate = subparsers.add_parser("g", aliases=["generate"], help="Make a part of a project")
    generate.add_argument("kind", choices=["unit"])
    generate.add_argument("name")
    check_parser = subparsers.add_parser("check", help="Find mistakes without starting the server. Imports app.py: trusted code only")
    docs_parser = subparsers.add_parser("docs", help="Write docs/api.md from the code")
    export_parser = subparsers.add_parser("export", help="Export the API without starting the app")
    export_parser.add_argument("format", nargs="?", default=None,
                               help="openapi, postman, bruno, proto or graphql; or the target with --asyncapi")
    export_parser.add_argument("target", nargs="?", default=None)
    export_parser.add_argument("--output", type=Path, metavar="PATH")
    export_parser.add_argument("--asyncapi", action="store_true", help="Export the AsyncAPI 3.0 event description")
    for name_parser in (check_parser, docs_parser):
        name_parser.add_argument("target", nargs="?", default="app.py")
    check_parser.add_argument("--json", action="store_true", help="print the problems as JSON")
    dev_parser = subparsers.add_parser("dev", help="Serve the app, again after each change")
    dev_parser.add_argument("target", nargs="?", default="app.py")
    dev_parser.add_argument("--sql", action="store_true", help="Show value-free query summaries by route")
    run_parser = subparsers.add_parser("run", help="Serve the app as vector.toml says")
    run_parser.add_argument("target", nargs="?", default="app.py")
    run_parser.add_argument("--flavor", choices=FLAVORS, default="release")
    for server_parser in (dev_parser, run_parser):
        server_parser.add_argument("--host", help="instead of [server] host")
        server_parser.add_argument("--port", type=int, help="instead of [server] port")
    config_parser = subparsers.add_parser("config", help="Show the settings and where they come from")
    config_commands = config_parser.add_subparsers(dest="action", required=True)
    show_parser = config_commands.add_parser("show", help="All settings of one flavor")
    show_parser.add_argument("--flavor", choices=FLAVORS, default="dev")
    diff_parser = config_commands.add_parser("diff", help="What two flavors do differently")
    diff_parser.add_argument("first", choices=FLAVORS)
    diff_parser.add_argument("second", choices=FLAVORS)
    for each in (show_parser, diff_parser):
        each.add_argument("--app", default="app.py", help="file or module with the app")
    explain_config = config_commands.add_parser("explain", help="Where the value of one setting comes from")
    explain_config.add_argument("key", help="section.field, for example shop.currency")
    explain_config.add_argument("--flavor", choices=FLAVORS, default="dev")
    explain_config.add_argument("--app", default="app.py", help="file or module with the app")
    check_config = config_commands.add_parser("check", help="Run the rules of each flavor, without starting the app")
    check_config.add_argument("--flavor", choices=FLAVORS, help="only this flavor (default: all)")
    check_config.add_argument("--json", action="store_true", help="print the findings as JSON")
    check_config.add_argument("--app", default="app.py", help="file or module with the app")
    secrets_parser = subparsers.add_parser("secrets", help="Encrypted secrets for each flavor")
    actions = secrets_parser.add_subparsers(dest="action", required=True)
    for action, text in (
        ("init", "Make the key of a flavor"),
        ("set", "Store a secret. It is asked for, or read from standard input"),
        ("list", "Show the names"),
        ("remove", "Remove a secret"),
        ("rekey", "Make a new key and encrypt everything again"),
        ("rotate", "Make a new key. The old key still opens values until retire"),
        ("retire", "Remove the old keys, once every value has the new key"),
    ):
        action_parser = actions.add_parser(action, help=text)
        if action in ("set", "remove"):
            action_parser.add_argument("name", help="section.field, for example shop.api_key")
        action_parser.add_argument("--flavor", choices=FLAVORS, default="dev")
        action_parser.add_argument("--app", default="app.py", help="file or module with the app")
    subparsers.add_parser("doctor", help="Check that this computer can run Vector2API")
    explain_parser = subparsers.add_parser("explain", help="Print how an app is wired")
    explain_parser.add_argument("target", nargs="?", default="app.py")
    explain_parser.add_argument("operation", nargs="?", help="show one operation, for example Orders.place")
    explain_parser.add_argument("--json", action="store_true",
                                help="print the app, or one operation with its name, as JSON")
    explain_parser.add_argument("--borders", action="store_true",
                                help="show the calls between features and the ones that break the shape's rules")
    call_parser = subparsers.add_parser("call", help="Call an operation over HTTP/3")
    call_parser.add_argument("operation", help="for example Orders.recent")
    call_parser.add_argument("values", nargs="*", metavar="name=value")
    call_parser.add_argument("--app", default="app.py", help="file or module with the app")
    call_parser.add_argument("--url", help="default: https://localhost with the port of [server]")
    call_parser.add_argument("--data", help="JSON body, or @file.json")
    call_parser.add_argument("--token", help="or set VECTOR_TOKEN")
    call_parser.add_argument("--ca", help="certificate file to trust")
    call_parser.add_argument("--timeout", type=float, default=10, metavar="SECONDS")
    call_parser.add_argument("--json", action="store_true", help="print status, time and body as JSON")
    call_parser.add_argument("--load", type=int, choices=range(1, 1001), metavar="COUNT",
                             help="call COUNT times and print the count, errors, p50 and p95 (with --json)")
    args = parser.parse_args(argv)

    try:
        settings_file.only_look = args.command not in ("run", "db", "jobs")
        return _COMMANDS[args.command](args)
    except (CliError, StartupError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 1
    finally:
        settings_file.only_look = False


def _new(args: argparse.Namespace) -> int:
    root = Path(args.name)
    if args.shape == "services":
        files = services_project(args.name, Path(), docker=args.docker)
        # Each service runs on its own, so it gets its own app folder, docs and .venv.
        home = root / "services" / FEATURE
    else:
        files = new_project(args.name, Path(), docker=args.docker, shape=args.shape)
        home = root
    for path in files:
        print(f"wrote  {path}")
    app = load_app(str(home / "app.py"))
    write_docs(app, home / "docs" / "api.md")
    print(f"wrote  {home / 'docs' / 'api.md'}")
    if not args.no_venv:
        make_venv(home)
        print(f"made   {home / '.venv'}")
    print(f"\nNext: cd {home}, then read README.md")
    return 0


def _add(args: argparse.Namespace) -> int:
    return _addons(args, add_addons)


def _remove(args: argparse.Namespace) -> int:
    return _addons(args, remove_addons)


def _addons(args: argparse.Namespace, plan_for) -> int:
    plan = plan_for(args.names, Path())
    for note in plan.notes:
        print(note)
    if not plan.changes:
        print("nothing to change")
        return 0
    for change in plan.changes:
        print(change.diff(), end="")
    if args.dry_run:
        print("dry run: nothing was written")
        return 0
    write_changes(plan.changes)
    for change in plan.changes:
        print(f"wrote  {change.path}")
    return 0


def _split(args: argparse.Namespace) -> int:
    text, blocked = split_plan(args.feature, Path())
    print(text)
    return 1 if blocked else 0


def _join(args: argparse.Namespace) -> int:
    raise CliError(
        f"vector join {args.service} is not built yet. Only the split plan exists "
        "(vector split). Nothing was changed"
    )


def _generate(args: argparse.Namespace) -> int:
    for path in new_unit(args.name, Path()):
        print(f"wrote  {path}")
    name = class_name(args.name)
    print(f"Add it to app.py: from features.{args.name}.unit import {name}, then App(..., {name})")
    return 0


def _check(args: argparse.Namespace) -> int:
    from vector2.devtools.checks.security import check_access, scan_project
    from vector2.devtools.checks.structure import warnings_of

    found: list[Finding] = list(scan_project(args.target))
    if not found:
        # Loading finds wrong types, wiring and unit boundaries.
        app = load_app(args.target)
        found.extend(check_access(app, args.target))
        found.extend(finding for unit in app._graph.units for finding in check_unit(unit))
        for flavor in app._config.flavors:
            try:
                unused = app._config.for_flavor(flavor).unused_secrets()
                found.extend(Finding("", 0, f"nothing uses the secret {name} of {flavor}") for name in unused)
            except StartupError as error:
                found.append(Finding("", 0, str(error)))
        path = docs_path(args.target)
        if is_outdated(app, path):
            found.append(Finding("", 0, f"{path} does not match the code. Run: vector docs {args.target}"))
        found.extend(warnings_of(folder_of(args.target)))
    problems = sum(finding.level == "error" for finding in found)
    if args.json:
        payload = {
            "version": 1,
            "ok": not problems,
            "findings": [
                {"file": finding.file or None, "line": finding.line or None,
                 "message": finding.message, "level": finding.level}
                for finding in found
            ],
        }
        print(json.dumps(payload, indent=2, ensure_ascii=False))
        return 1 if problems else 0
    for finding in found:
        print(finding)
    print(f"{problems} problem{'s' if problems != 1 else ''}" if problems else "ok")
    return 1 if problems else 0


def _docs(args: argparse.Namespace) -> int:
    path = docs_path(args.target)
    changed = write_docs(load_app(args.target), path)
    print(f"{'wrote ' if changed else 'same  '} {path}")
    return 0


def _export(args: argparse.Namespace) -> int:
    from vector2.cli.export import write_export

    names = {"openapi": "openapi.json", "postman": "postman.json", "bruno": "bruno",
             "proto": "vector.proto", "graphql": "schema.graphql", "asyncapi": "asyncapi.json"}
    formats = ("openapi", "postman", "bruno", "proto", "graphql")
    positional = [item for item in (args.format, args.target) if item is not None]
    if args.asyncapi:
        if len(positional) > 1 or any(item in formats for item in positional):
            raise CliError("Use --asyncapi with a target only, for example: vector export --asyncapi app.py")
        kind = "asyncapi"
        target = positional[0] if positional else "app.py"
    else:
        if not positional or positional[0] not in formats:
            raise CliError("Choose a format: openapi, postman, bruno, proto or graphql, or use --asyncapi.")
        kind = positional[0]
        target = positional[1] if len(positional) > 1 else "app.py"
    destination = args.output if args.output is not None else folder_of(target) / "docs" / names[kind]
    files = write_export(load_app(target), kind, destination)
    print(f"Exported {len(files)} files to {destination}.")
    return 0


def _dev(args: argparse.Namespace) -> int:
    return develop(args.target, args.host, args.port, sql=args.sql)


def _run(args: argparse.Namespace) -> int:
    os.environ[FLAVOR_VARIABLE] = args.flavor
    app = load_app(args.target)
    config = app._config
    from vector2.config.rules import enforce

    for warning in enforce(config):  # raises when a rule of this flavor is refused
        print(warning, file=sys.stderr)
    server = config.server
    if server.cert and server.key:
        cert, key = config.folder / server.cert, config.folder / server.key
    elif server.cert or server.key:
        raise CliError("[server] needs cert and key, not only one of them")
    elif args.flavor == "dev":
        cert, key = dev_certificate(folder_of(args.target))
    else:
        raise CliError(
            f"{args.flavor} needs a certificate. Set cert and key in [flavors.{args.flavor}.server]"
        )
    host = args.host or server.host
    port = server.port if args.port is None else args.port
    from vector2.runtime.supervisor import SEAT

    # A worker of a supervisor runs this again: the first process has chosen.
    if SEAT not in os.environ:
        from vector2.cli.host import hand_over

        hand_over(app, args.target, host, port, cert, key)  # does not return for vector2-server
    app.run(host, port, cert=cert, key=key, workers=server.workers)
    return 0


def _config(args: argparse.Namespace) -> int:
    config = load_app(args.app)._config
    if args.action == "explain":
        from vector2.config.explain import explain

        print("\n".join(explain(config, args.key, args.flavor)))
        return 0
    if args.action == "check":
        from vector2.cli.config_check import run_check

        return run_check(config, args.flavor, args.json)
    if args.action == "show":
        for name, value, source in config.for_flavor(args.flavor).rows():
            print(f"{name} = {value}  ({source})")
        return 0
    first, second = (
        {name: value for name, value, _ in config.for_flavor(flavor).rows()}
        for flavor in (args.first, args.second)
    )
    for name, value in first.items():
        if value != second[name]:
            print(f"{name}: {value} -> {second[name]}")
    return 0


def _connect(args: argparse.Namespace) -> int:
    from vector2.cli.connect import command

    return command(args)


def _secrets(args: argparse.Namespace) -> int:
    vault = Vault(folder_of(args.app), args.flavor)
    match args.action:
        case "init":
            print(f"made   {vault.init()}")
            print("Keep a copy in a safe place. Without it the secrets are lost. Never put it into Git")
        case "set":
            # Not an argument: other users of the computer and the history see those.
            if sys.stdin.isatty():
                value = getpass.getpass(f"{args.name} for {args.flavor}: ")
            else:
                value = sys.stdin.read().removesuffix("\n")
            vault.set(args.name, value)
            print(f"stored {args.name} for {args.flavor} in {vault.path}")
        case "list":
            for name in vault.names():
                print(name)
        case "remove":
            vault.remove(args.name)
            print(f"removed {args.name} for {args.flavor}")
        case "rekey":
            print(f"made   {vault.rekey()}. Copy it to every server of {args.flavor}")
        case "rotate":
            key, count = vault.rotate()
            print(f"made   {key} and sealed {count} secret(s) again for {args.flavor}")
            print(f"kept   {vault.retired_path()} to read values until `vector secrets retire`")
            print(f"Copy {key} to every server of {args.flavor}, then run: vector secrets retire --flavor {args.flavor}")
        case "retire":
            print(f"removed {vault.retire()} old key(s) for {args.flavor}")
    return 0


def _doctor(args: argparse.Namespace) -> int:
    checks = diagnose()
    print(report(checks))
    return 1 if any_failed(checks) else 0


def _explain(args: argparse.Namespace) -> int:
    if args.borders:
        if args.operation or args.json:
            raise CliError("--borders shows the whole project. Leave out the operation and --json.")
        text, problems = borders_report(Path())
        print(text)
        return 1 if problems else 0
    app = load_app(args.target)
    if args.operation is None:
        if args.json:
            print(json.dumps(app_info(app), indent=2, ensure_ascii=False))
            return 0
        print(explain(app))
        return 0
    info = operation_info(app, args.operation)
    print(json.dumps({"version": 1, **info}, indent=2, ensure_ascii=False) if args.json else render_operation(info))
    return 0


def _call(args: argparse.Namespace) -> int:
    if args.load is not None:
        if not args.json:
            raise CliError("--load prints its summary as JSON. Add --json.")
        return _load(args)
    app, ca = _target(args)
    started = time.perf_counter()  # the app is loaded before the clock starts: only the call is timed
    headers: list[tuple[str, str]] = []
    status, text = _call_once(args, app, ca, headers)
    if args.json:
        try:
            body = json.loads(text)
        except ValueError:
            body = text  # a stream or an empty answer
        elapsed_ms = (time.perf_counter() - started) * 1000
        # Headers are pairs in their order, since a name such as set-cookie can come twice.
        payload = {"version": 1, "operation": args.operation, "status": status,
                   "elapsed_ms": round(elapsed_ms, 2), "headers": [list(pair) for pair in headers], "body": body}
        print(json.dumps(payload, ensure_ascii=False))
        return 0 if status < 400 else 1
    print(text)
    if status >= 400:
        print(f"status {status}", file=sys.stderr)
        return 1
    return 0


def _target(args: argparse.Namespace):
    app = load_app(args.app)
    if args.url is None:
        args.url = f"https://localhost:{app._config.server.port}"
    return app, args.ca or trusted_for(folder_of(args.app), args.url)


def _call_once(args: argparse.Namespace, app, ca: str | None,
               headers: list[tuple[str, str]] | None = None) -> tuple[int, str]:
    options = {} if headers is None else {"answer_headers": headers}
    return call(
        app,
        args.operation,
        args.values,
        url=args.url,
        data=args.data,
        token=args.token,
        ca=ca,
        timeout=args.timeout,
        **options,
    )


def _load(args: argparse.Namespace) -> int:
    app, ca = _target(args)
    durations: list[float] = []
    errors = 0
    for index in range(args.load):
        started = time.perf_counter()
        try:
            status, _ = _call_once(args, app, ca)
        except CliError:
            if index == 0:
                raise  # the first call shows a wrong address or a missing certificate
            status = 599  # a later call that cannot reach the app counts as an error
        durations.append((time.perf_counter() - started) * 1000)
        errors += status >= 400
    payload = {"version": 1, "operation": args.operation,
               "load": {"count": args.load, "errors": errors, **summarize_durations(durations)}}
    print(json.dumps(payload, ensure_ascii=False))
    return 0 if errors == 0 else 1


def _test(args: argparse.Namespace) -> int:
    from vector2.cli.test_command import command
    return command(args)


def _dashboard(args: argparse.Namespace) -> int:
    from vector2.cli.dashboard import dashboard
    return dashboard(Path.cwd(), args)


def _graph(args: argparse.Namespace) -> int:
    from vector2.cli.dashboard import graph
    return graph(Path.cwd(), args.kind)


def _profile(args: argparse.Namespace) -> int:
    from vector2.cli.profile import command
    return command(args)


def _pulse(args: argparse.Namespace) -> int:
    import json
    from vector2.runtime.pulse_store import PulseStoreBusy, read_records

    if args.follow:
        if args.route is not None:
            raise CliError("Use --route without --follow.")
        from vector2.cli.pulse_follow import follow
        return follow(Path.cwd())
    try:
        records = read_records(Path.cwd(), limit=args.limit)
        if args.route is not None:
            records = [record for record in records if record["route"] == args.route]
    except PulseStoreBusy as error:
        raise CliError(str(error)) from None
    except (ValueError, OSError):
        if sys.platform != "linux":  # the record store refuses Windows: its file checks need Linux
            raise CliError("vector pulse needs Linux: its record store uses Linux file handles. Use WSL on Windows.") from None
        raise CliError("Cannot read Pulse records. Check the local database and project permissions.") from None
    print(json.dumps(records, separators=(",", ":")))
    return 0


def _agent(args: argparse.Namespace) -> int:
    if args.action in {"propose", "list", "apply", "reject"}:
        from vector2.cli.agent_change import command as change_command
        return change_command(Path.cwd(), args)
    if args.action == "task":
        from vector2.cli.task import command as task_command
        return task_command(Path.cwd(), args)
    from vector2.cli.agent_setup import command
    return command(Path.cwd(), args)


def _decision(args: argparse.Namespace) -> int:
    from vector2.cli.decide import command
    return command(Path.cwd(), args)


def _mcp(args: argparse.Namespace) -> int:
    # Guard checks every MCP write and run, and Guard runs only on Linux. Without this,
    # the server would start and then fail each Guard tool call with an unclear error.
    if sys.platform != "linux":
        raise CliError("vector mcp needs Linux, because Guard runs only on Linux. Use WSL on Windows.")
    if args.approve_action is not None:
        raise CliError("--approve-action was removed. Approve the action at a terminal with vector guard grant, "
                       "then retry it.")
    from vector2.cli.mcp import start
    policy = Policy(role=args.role, level=args.level, allow_tests=args.allow_tests,
                    allow_db_doctor=args.allow_db_doctor)
    app_tools = None
    if args.expose:
        from vector2.devtools.mcp.operations import AppTools

        if not args.app_origin or not args.app_ca:
            raise CliError("Set --app-origin and --app-ca for MCP app operations.")
        root = Path.cwd()
        path = Path(args.app).resolve()
        if not path.is_relative_to(root.resolve()) or path.suffix != ".py":
            raise CliError("Choose a trusted app file inside the project.")
        app_tools = AppTools(load_app(str(path)), args.expose, url=args.app_origin, ca=args.app_ca,
                             token=os.environ.get("VECTOR_MCP_TOKEN"), level=policy.level)
    return start(Path.cwd(), policy, app_tools=app_tools)


def _guard(args: argparse.Namespace) -> int:
    from vector2.cli.guard import command
    return command(Path.cwd(), args)


def _audit(args: argparse.Namespace) -> int:
    from vector2.cli.audit import audit
    return audit(Path.cwd())


def _jobs(args: argparse.Namespace) -> int:
    from vector2.cli.jobs import command
    return command(args)


def _rag(args: argparse.Namespace) -> int:
    from vector2.rag import schema_sql

    print(schema_sql(upgrade=args.action == "upgrade"), end="")
    return 0


def _ai(args: argparse.Namespace) -> int:
    if args.action == "eval":
        from vector2.cli.ai_eval import run_eval

        return run_eval(args)
    if args.action == "usage":
        from vector2.cli.ai_usage import run_usage

        return run_usage(args)
    from vector2.ai.ledger import schema_sql

    print(schema_sql(upgrade=args.action == "upgrade"), end="")
    return 0


_COMMANDS = {
    "test": _test,
    "dashboard": _dashboard,
    "graph": _graph,
    "profile": _profile,
    "pulse": _pulse,
    "agent": _agent,
    "decision": _decision,
    "guard": _guard,
    "mcp": _mcp,
    "audit": _audit,
    "db": database.command,
    "release": release.command,
    "build": native_build.command,
    "rag": _rag,
    "ai": _ai,
    "jobs": _jobs,
    "new": _new,
    "add": _add,
    "remove": _remove,
    "split": _split,
    "join": _join,
    "g": _generate,
    "generate": _generate,
    "check": _check,
    "dev": _dev,
    "docs": _docs,
    "export": _export,
    "run": _run,
    "config": _config,
    "secrets": _secrets,
    "connect": _connect,
    "doctor": _doctor,
    "explain": _explain,
    "call": _call,
}


if __name__ == "__main__":
    sys.exit(main())
