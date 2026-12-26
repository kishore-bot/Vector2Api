"""`vector agent task start | show | end`: the operator's side of the task scope."""

import json
import sys
from pathlib import Path

from vector2.devtools.context.scope import changed_outside, current, end, start
from vector2.devtools.guard import store as guard_store
from vector2.devtools.guard.change import _safe


def command(root: Path, args) -> int:
    """`vector agent task start | show | end`, for the operator."""
    try:
        if args.step == "show":
            task = current(root)
            outside_now = [] if task is None else changed_outside(root)
            found = {"task": None if task is None else task.name, "allow": [] if task is None else task.allow,
                     "changed_outside": outside_now[:100]}
            print(json.dumps(found))
            return 1 if outside_now else 0
        if args.step == "start":
            question = f"Task {args.name!r} may change only {', '.join(args.allow)}."
        else:
            left = _left(root)
            question = f"End the task. {len(left)} files outside of it were changed" + (f": {', '.join(left[:20])}" if left
                                                                                       else ".")
        if not _asked(_safe(question)):
            print("Nothing changed.", file=sys.stderr)
            return 1
        if args.step == "start":
            start(root, args.name, args.allow)
        else:
            end(root)
        guard_store.audit(root, "task", f"task_{args.step}", "ALLOW", [])
    except (OSError, ValueError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 1
    print("The task is running." if args.step == "start" else "The task has ended.")
    return 0


def _left(root: Path) -> list[str]:
    try:
        return changed_outside(root)
    except ValueError:
        return []


def _asked(question: str) -> bool:
    if not sys.stdin.isatty() or not sys.stderr.isatty():
        print("This needs an interactive terminal.", file=sys.stderr)
        return False
    print(f"{question}\nType APPROVE and press Enter: ", end="", file=sys.stderr, flush=True)
    return sys.stdin.readline(64) == "APPROVE\n"
