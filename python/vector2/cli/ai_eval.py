"""`vector ai eval`: score recorded AI cases offline, with a threshold and a baseline check."""

import asyncio
import json
from pathlib import Path

from vector2.ai import evals
from vector2.core.errors import Invalid


def run_eval(args) -> int:
    """Replay the recorded outputs in a case file. Exit 0 only when the threshold and baseline pass."""
    if not args.path:
        raise SystemExit("Give the case file: vector ai eval CASES.json")
    if not 0 <= args.threshold <= 1:
        raise SystemExit("Set --threshold from 0 to 1.")
    baseline = None
    if args.baseline:
        try:
            baseline = float(json.loads(Path(args.baseline).read_text(encoding="utf-8"))["score"])
        except (OSError, ValueError, KeyError, TypeError):
            raise SystemExit("The baseline must be a JSON report with a score field.") from None
    try:
        cases = evals.load_cases(Path(args.path))
        report = asyncio.run(evals.run(cases, evals.replay_target, threshold=args.threshold,
                                       baseline=baseline, tolerance=args.tolerance))
    except Invalid as error:
        raise SystemExit(str(error)) from None
    print(evals.report_json(report))
    return 0 if report.ok else 1
