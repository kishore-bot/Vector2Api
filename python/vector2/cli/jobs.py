"""Operator commands for the local application's PostgreSQL job queue."""

import argparse
import asyncio
import json
import os
import re
import sys
from uuid import UUID

from vector2.core import osfs
from vector2.cli.load import load_app
from vector2.config.settings import FLAVORS, FLAVOR_VARIABLE
from vector2.core.errors import CliError, DatabaseError, VectorError
from vector2.data.db import open_db
from vector2.runtime.workers import on_signals, own_seat, supervise_jobs

_FIELDS = ("id", "name", "state", "attempt", "retries", "priority", "due_at", "finished_at",
           "error_type", "error_code", "error_place")


def register(subparsers) -> None:
    """Add the jobs command family to vector."""
    group = subparsers.add_parser("jobs", help="Run and inspect background jobs")
    actions = group.add_subparsers(dest="action", required=True)
    for action, help_text in (
        ("run", "Run background jobs without HTTP"),
        ("list", "List job status without payloads"),
        ("dead", "List dead letters without payloads"),
        ("retry", "Requeue one dead job"),
        ("retry-all", "Requeue dead letters for one job name"),
        ("drop", "Remove one job with no active lease"),
    ):
        parser = actions.add_parser(action, help=help_text, allow_abbrev=False)
        parser.add_argument("--app", default="app.py", help="file or module with the app")
        parser.add_argument("--flavor", choices=FLAVORS, default="dev")
        if action in ("retry", "drop"):
            parser.add_argument("id", metavar="ID", type=UUID)
            parser.add_argument("--confirm", metavar="ID", type=UUID, help="confirm the job ID in UAT or release")
        if action == "retry-all":
            parser.add_argument("name", metavar="NAME", help="exact job name from vector jobs dead")
            parser.add_argument("--confirm", metavar="NAME", help="confirm the job name in UAT or release")
            parser.add_argument("--batch-size", type=int, choices=range(1, 1001), metavar="COUNT", default=100)
        if action in ("list", "dead"):
            parser.add_argument("--limit", type=int, choices=range(1, 1001), metavar="COUNT", default=100)
        if action == "run":
            parser.add_argument("--workers", type=int, choices=range(1, 65), metavar="COUNT", default=1)


async def _run(app, seat) -> None:
    stopped = asyncio.Event()
    loop = asyncio.get_running_loop()
    async with app.serve_jobs() as runner:
        def stop():
            runner.stop_claiming()
            stopped.set()

        on_signals(loop, stop)
        if seat is not None:
            seat.ready()
        else:
            print("running jobs (1 worker)", flush=True)
        await stopped.wait()


async def _operate(app, args: argparse.Namespace) -> None:
    from vector2.jobs.store import JobStore

    config = app._config
    if config.database is None:
        raise CliError("Configure [database] before inspecting the PostgreSQL job queue.")
    async with open_db(config.database, config.folder) as db:
        store = JobStore(db)
        await store.check()
        if args.action in ("list", "dead"):
            if args.action == "list":
                known = app._graph.jobs.keys() | app._graph.job_aliases.keys()
                async for name, count in store.unregistered(known):
                    print(f"Warning: Unregistered job {name} has {count} unfinished rows. "
                          "Restore its declaration or add an alias.", file=sys.stderr)
            rows = await store.list(dead=args.action == "dead", limit=args.limit)
            safe = [{key: row[key] for key in _FIELDS if key in row} for row in rows]
            print(json.dumps(safe, default=str, separators=(",", ":")))
            return
        if args.action == "retry-all":
            count = await store.retry_all(args.name, batch_size=args.batch_size)
            print(f"requeued {count} dead jobs for {args.name}")
            return
        change = store.retry if args.action == "retry" else store.drop
        if not await change(str(args.id)):
            raise CliError("The job is missing or its state does not allow this operation. Run vector jobs list.")
        print(f"{args.action} {args.id}")


def command(args: argparse.Namespace) -> int:
    """Run one jobs command under the selected flavor."""
    if args.action in ("retry", "drop") and args.flavor != "dev" and args.confirm != args.id:
        raise CliError("Pass --confirm with the exact job ID to change a UAT or release queue.")
    if args.action == "retry-all":
        if len(args.name) > 160 or not re.fullmatch(
            r"(?:[A-Za-z_][A-Za-z0-9_]*\.){1,2}[A-Za-z_][A-Za-z0-9_]*", args.name,
        ):
            raise CliError("Pass the exact job name shown by vector jobs dead.")
        if args.flavor != "dev" and args.confirm != args.name:
            raise CliError("Pass --confirm with the exact job name to change a UAT or release queue.")
    previous = os.environ.get(FLAVOR_VARIABLE)
    os.environ[FLAVOR_VARIABLE] = args.flavor
    try:
        if args.action == "run":
            seat = own_seat()
            if seat is None and args.workers > 1:
                supervise_jobs(args.workers)
        app = load_app(args.app)
        if app._config.flavor != args.flavor:
            raise CliError("The app changed the requested flavor. Check its configuration.")
        if args.action == "run":
            asyncio.run(_run(app, seat), loop_factory=osfs.selector_loop_factory(app._config.server.loop))
        else:
            asyncio.run(_operate(app, args), loop_factory=osfs.selector_loop_factory(app._config.server.loop))
    except (DatabaseError, VectorError):
        raise CliError("The jobs operation failed. Check PostgreSQL connectivity and vector db status.") from None
    finally:
        if previous is None:
            os.environ.pop(FLAVOR_VARIABLE, None)
        else:
            os.environ[FLAVOR_VARIABLE] = previous
    return 0
