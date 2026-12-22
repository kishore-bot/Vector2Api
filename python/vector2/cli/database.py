"""PostgreSQL diagnostics and migrations for the CLI and development reloader."""

import argparse
import asyncio
import os
import re
from pathlib import Path

from vector2.api.app import App
from vector2.cli.load import folder_of, load_app
from vector2.config.settings import FLAVOR_VARIABLE, FLAVORS
from vector2.core.errors import CliError, DatabaseError, VectorError


def register(subparsers) -> None:
    """Add the database command family to vector."""
    db = subparsers.add_parser("db", help="Inspect PostgreSQL and manage migrations")
    commands = db.add_subparsers(required=True)
    for action, description in (
        ("doctor", "Check connections, replication, migrations and long transactions"),
        ("analyze", "Review query plans, table scans and missing indexes"),
        ("explain", "Show the PostgreSQL plan of a native page"),
        ("init", "Initialize migrations for this project"),
        ("status", "Show applied and pending migrations"),
        ("schema diff", "Compare the database with the models"),
        ("migration create", "Create a named migration"),
        ("generate", "Generate a migration from the models"),
        ("inspect", "Review pending changes and their SQL"),
        ("apply", "Apply pending migrations"),
        ("migrate", "Generate and apply changes"),
        ("rollback", "Reverse the last migration if possible"),
        ("baseline", "Adopt an existing database after review"),
    ):
        group, _, leaf = action.partition(" ")
        parser = commands.add_parser(group, help=description)
        if leaf:
            parser = parser.add_subparsers(required=True).add_parser(leaf, help=description)
        parser.set_defaults(action=leaf or group, name="", approve="", rename=())
        parser.add_argument("--app", default="app.py", help="file or module with the app")
        parser.add_argument("--flavor", choices=FLAVORS, default="dev")
        if action == "explain":
            parser.add_argument("operation", metavar="Unit.name")
        if leaf == "create":
            parser.add_argument("name")
        if action in ("apply", "migrate", "rollback", "baseline"):
            parser.add_argument("--approve", metavar="DIGEST", help="approve this exact plan")
        if action in ("migration create", "generate", "migrate"):
            parser.add_argument("--rename", action="append", default=[], metavar="OLD=NEW",
                                help="table.old=new for a column, old=new for a table. Repeat as needed")


def command(args: argparse.Namespace) -> int:
    """Load the app under the selected flavor, even when called from another program."""
    renames = {}
    for item in args.rename:
        if not re.fullmatch(r"[A-Za-z_]\w*(?:\.[A-Za-z_]\w*)?=[A-Za-z_]\w*", item, re.ASCII):
            raise CliError("use --rename table.old=new for a column or --rename old=new for a table")
        old, new = item.split("=")
        if old in renames:
            raise CliError(f"choose only one new name for {old}")
        renames[old] = new
    previous = os.environ.get(FLAVOR_VARIABLE)
    os.environ[FLAVOR_VARIABLE] = args.flavor
    try:
        app = load_app(args.app)
        if app._config.flavor != args.flavor:
            raise CliError("the app changed the requested flavor, check its configuration")
        folder = folder_of(args.app).resolve()
        if args.action in ("doctor", "analyze", "explain"):
            from vector2.data.doctor import diagnose

            try:
                print(asyncio.run(diagnose(app, folder, args.action, getattr(args, "operation", None))))
            except (DatabaseError, VectorError) as exc:
                raise CliError(f"{exc.code or 'E_DATABASE'}: check database permissions and connectivity") from None
            except OSError:
                raise CliError("cannot read the project or database. Check access and configuration") from None
        else:
            migrate(app, folder, args.action, name=args.name, approve=args.approve, renames=renames)
    finally:
        if previous is None:
            os.environ.pop(FLAVOR_VARIABLE, None)
        else:
            os.environ[FLAVOR_VARIABLE] = previous
    return 0


def migrate(app: App, folder: Path, action: str, **options) -> None:
    """Run one action and report failures before the reloader switches versions."""
    from vector2.data.migrate import run

    settings = app._config.database
    if settings is not None and settings.kind != "postgres":
        raise CliError(f"vector db {action} is PostgreSQL only in this release. "
                       f"For kind {settings.kind!r} see vector db doctor")
    try:
        report = asyncio.run(run(app, folder, action, **options))
    except (DatabaseError, VectorError) as exc:
        code = exc.code or "E_DATABASE"
        raise CliError(f"{code}: database operation failed. Check vector db status and the database settings") from None
    except OSError:
        raise CliError("cannot access migrations or PostgreSQL. Check permissions and settings") from None
    if report:
        print(report, flush=True)
