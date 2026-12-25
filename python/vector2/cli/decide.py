"""`vector decision add | list | confirm`: the operator's side of the decision memory."""

import json
import sys
from dataclasses import asdict
from datetime import UTC, datetime
from pathlib import Path

from vector2.devtools.context import scope
from vector2.devtools.context.decisions import Draft, confirm_text, read_decisions, write_text
from vector2.devtools.context.index import Reader


def command(root: Path, args) -> int:
    try:
        index = Reader(root).read()
        if args.step == "list":
            decisions, broken = read_decisions(root, index)
            print(json.dumps({"decisions": [asdict(one) for one in decisions], "broken": broken}))
            return 1 if broken or any(one.stale and one.status == "active" for one in decisions) else 0
        if args.step == "confirm":
            file, text = confirm_text(root, index, args.id)
            file.write_text(text, encoding="utf-8", newline="\n")
        else:
            draft = Draft(args.title, args.why, args.kind, tuple(args.about), args.replaces)
            name, text = write_text(root, index, draft, datetime.now(UTC).date())
            file = root / name
            file.parent.mkdir(parents=True, exist_ok=True)
            with file.open("x", encoding="utf-8", newline="\n") as stream:
                stream.write(text)
        scope.accept(root, [file.relative_to(root).as_posix()])
    except (OSError, ValueError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 1
    print(file.relative_to(root).as_posix())
    return 0
