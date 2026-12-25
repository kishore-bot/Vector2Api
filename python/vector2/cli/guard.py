"""`vector guard`: one local operator request to the Guard."""

import json
import sys
from pathlib import Path

from vector2.devtools.guard import store as guard_store
from vector2.devtools.guard.guard import Guard, _report
from vector2.devtools.guard.policy import Policy


def command(root: Path, args) -> int:
    """Run one local operator request and print machine-readable, value-free results."""
    if sys.platform != "linux":
        print("vector guard needs Linux, because Guard checks file owners and permissions. Use WSL on Windows.",
              file=sys.stderr)
        return 1
    try:
        if args.stage == "activity":
            result = {"events": guard_store.activity(root)}
        elif args.stage == "preview":
            result = {"digest": guard_store.preview(root)["digest"]}
        elif args.stage == "approve":
            if not sys.stdin.isatty() or not sys.stderr.isatty():
                print("Guard approval requires an interactive terminal.", file=sys.stderr)
                result = _report("DENY", ["G003"])
            else:
                print("Type APPROVE and press Enter to accept the reviewed Guard rules: ",
                      end="", file=sys.stderr, flush=True)
                if sys.stdin.readline(64) == "APPROVE\n":
                    guard_store.approve(root, args.digest)
                    result = _report("ALLOW", [])
                else:
                    result = _report("DENY", ["G003"])
        elif args.stage == "pre":
            policy = Policy(args.role, args.level, args.allow_tests, args.allow_db_doctor)
            values = {k: getattr(args, k) for k in ("unit", "contract", "name") if getattr(args, k) is not None}
            result = Guard(root, policy).pre(args.tool, values)
        else:
            result = Guard(root, Policy(allow_tests=args.stage == "task"),
                           getattr(args, "approve_action", None)).check(args.stage)
    except (OSError, ValueError, RecursionError):
        result = _report("DENY", ["G003"])
    print(json.dumps(result, separators=(",", ":")))
    return {"ALLOW": 0, "DENY": 1, "ASK": 2}[result.get("decision", "ALLOW")]
