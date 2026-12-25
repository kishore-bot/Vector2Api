"""`vector agent propose | list | apply | reject`: the operator's side of reviewed changes."""

import json
import sys
from pathlib import Path

from vector2.devtools.guard.change import apply, propose, reject, summaries
from vector2.devtools.guard.policy import Policy

_INPUT_LIMIT = 512 * 1024


def _terminal_confirm() -> bool:
    if not sys.stdin.isatty() or not sys.stderr.isatty():
        print("Apply needs an interactive terminal. Nothing changed.", file=sys.stderr)
        return False
    print("Type APPROVE and press Enter to apply this reviewed change: ", end="", file=sys.stderr, flush=True)
    return sys.stdin.readline(64) == "APPROVE\n"


def command(root: Path, args) -> int:
    """Run one operator request and print value-free JSON. Returns 0 only for an allowed result."""
    try:
        if args.action == "propose":
            if args.file.stat().st_size > _INPUT_LIMIT:
                raise ValueError("Reduce the size of the proposal file.")
            payload = json.loads(args.file.read_text(encoding="utf-8"))
            result = propose(root, payload, Policy())
        elif args.action == "list":
            result = {"proposals": summaries(root)}
        elif args.action == "apply":
            result = apply(root, args.id, _terminal_confirm, show=lambda line: print(line, file=sys.stderr))
        else:
            result = reject(root, args.id)
    except (OSError, ValueError, RecursionError, json.JSONDecodeError):
        result = {"decision": "DENY", "codes": ["G003"],
                  "message": "Check the proposal, the approved Guard rules and project permissions."}
    print(json.dumps(result, separators=(",", ":")))
    return 0 if result.get("decision", "ALLOW") == "ALLOW" else 1
