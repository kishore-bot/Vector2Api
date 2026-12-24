"""`vector ai usage`: the usage and cost report of one tenant, from the app's PostgreSQL ledger."""

import argparse
import asyncio
import json
from dataclasses import asdict
from datetime import date, timedelta

from vector2.ai.usage import usage_report
from vector2.cli.load import load_app
from vector2.core import osfs
from vector2.core.errors import CliError, DatabaseError, Invalid, VectorError
from vector2.data.db import open_db


def run_usage(args: argparse.Namespace) -> int:
    """Print the report for `--tenant`. Costs are estimates from the configured prices."""
    end = date.fromisoformat(args.end) if args.end else date.today()
    start = date.fromisoformat(args.start) if args.start else end - timedelta(days=args.days - 1)
    if not args.tenant:
        raise CliError("Name the tenant with --tenant. The report never mixes tenants.")
    app = load_app(args.app)
    try:
        report = asyncio.run(_load(app, args.tenant, start, end),
                             loop_factory=osfs.selector_loop_factory(app._config.server.loop))
    except Invalid as error:
        raise CliError(str(error)) from None
    except (DatabaseError, VectorError):
        raise CliError("The usage report failed. Check PostgreSQL connectivity and the AI ledger upgrade.") from None
    if args.json:
        print(json.dumps(asdict(report), default=str, indent=2))
        return 0
    print(f"Usage for tenant {args.tenant} from {start} to {end} (costs are estimates, micro-units)")
    print("day\tuser\tfeature\tprovider\tmodel\tcalls\tfailed\trefused\tinput\toutput\tcached\twritten\tcost\tavg_s\tp95_s")
    for row in report.rows:
        print("\t".join(str(value) if value is not None else "-" for value in (
            row.day, row.user or "-", row.feature or "(none)", row.provider, row.model, row.calls,
            row.failures, row.refused, row.input, row.output, row.cached, row.written, row.cost,
            None if row.average is None else round(row.average, 3),
            None if row.p95 is None else round(row.p95, 3))))
    if report.truncated:
        print("(more rows exist; narrow the window)")
    return 0


async def _load(app, tenant: str, start: date, end: date):
    config = app._config
    if config.database is None:
        raise CliError("Configure [database] before reading the AI usage report.")
    async with open_db(config.database, config.folder) as db:
        return await usage_report(db, tenant=tenant, start=start, end=end)
