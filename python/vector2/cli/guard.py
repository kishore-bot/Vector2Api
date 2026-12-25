"""`vector guard`: one local operator request to the Guard."""

import json
import sys
from pathlib import Path

from vector2.devtools.guard import store as guard_store
from vector2.devtools.guard.guard import Guard, _report
from vector2.devtools.guard.policy import Policy

_APPROVAL_FLAG = ("--approve-action was removed. Approve the action at a terminal with vector guard grant, "
                  "then retry it.")


def _terminal() -> bool:
    return sys.stdin.isatty() and sys.stderr.isatty()


def _grant(root: Path, digest: str | None) -> dict:
    """Show pending actions, or grant one after the operator types APPROVE. Only a terminal may do this."""
    if not _terminal():
        print("Guard approval requires an interactive terminal.", file=sys.stderr)
        return _report("DENY", ["G003"])
    if digest is None:
        return {"pending": guard_store.pending(root)}
    chosen = [item for item in guard_store.pending(root) if item["digest"] == digest]
    if not chosen:
        return _report("DENY", ["G003"])
    print(f"Grant once, for 10 minutes: {chosen[0]['tool']} {chosen[0]['arguments']}\n"
          "Type APPROVE and press Enter: ", end="", file=sys.stderr, flush=True)
    if sys.stdin.readline(64) != "APPROVE\n":
        return _report("DENY", ["G003"])
    guard_store.grant(root, digest)
    return _report("ALLOW", [])


def command(root: Path, args) -> int:
    """Run one local operator request and print machine-readable, value-free results."""
    if sys.platform != "linux":
        print("vector guard needs Linux, because Guard checks file owners and permissions. Use WSL on Windows.",
              file=sys.stderr)
        return 1
    if getattr(args, "approve_action", None) is not None:
        print(_APPROVAL_FLAG, file=sys.stderr)
        print(json.dumps(_report("DENY", ["G003"]), separators=(",", ":")))
        return 1
    try:
        if args.stage == "activity":
            result = {"events": guard_store.activity(root)}
        elif args.stage == "grant":
            result = _grant(root, args.digest)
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
            result = Guard(root, Policy(allow_tests=args.stage == "task")).check(args.stage)
    except (OSError, ValueError, RecursionError):
        result = _report("DENY", ["G003"])
    print(json.dumps(result, separators=(",", ":")))
    return {"ALLOW": 0, "DENY": 1, "ASK": 2}[result.get("decision", "ALLOW")]
