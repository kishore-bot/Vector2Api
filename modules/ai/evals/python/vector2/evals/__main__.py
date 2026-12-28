"""`vector2 eval`. Exit 0: every score reaches its minimum; 1: one does not;
2: the cases could not be run."""

import argparse
import asyncio
import json
import os
import sys

# The flavors of the module testing. Cases never run in a production one.
_FLAVORS = ("dev", "uat")


def main(arguments: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="vector2 eval", description=__doc__)
    parser.add_argument("file", nargs="?", default="evals.py", help="the file with the Suites")
    parser.add_argument("--app", default="app.py", help="the app: file.py[:name] or module[:name]")
    parser.add_argument("--flavor", default="dev", help="dev (default) or uat")
    parser.add_argument("--json", action="store_true", help="one JSON object, for CI")
    asked = parser.parse_args(arguments)
    if asked.flavor not in _FLAVORS:
        print(f"error: vector2 eval never runs in {asked.flavor}; use --flavor dev or uat", file=sys.stderr)
        return 2
    # Set before the app is imported, and whatever the environment says.
    os.environ["VECTOR_FLAVOR"] = asked.flavor
    sys.path.insert(0, os.getcwd())
    try:
        from vector2.evals import _run

        app = _run.app_of(asked.app)
        scores = asyncio.run(_run.run(app, _run.suites_of(asked.file)), loop_factory=_factory())
    except Exception as error:
        print(f"error: {type(error).__name__}: {error}", file=sys.stderr)
        return 2
    try:
        _print(scores, asked.json)
        sys.stdout.flush()
    except BrokenPipeError:
        # The reader is gone (`| head`). Python would complain again at the exit flush.
        os.dup2(os.open(os.devnull, os.O_WRONLY), sys.stdout.fileno())
    return 0 if all(one.ok for one in scores) else 1


def _factory():
    return asyncio.SelectorEventLoop if sys.platform == "win32" else None


def _print(scores, as_json: bool) -> None:
    if as_json:
        suites = [
            {"suite": one.suite, "score": round(one.score, 4), "minimum": one.minimum, "ok": one.ok,
             "failed": [{"case": name, "reasons": list(why)} for name, why in one.cases if why]}
            for one in scores
        ]
        print(json.dumps({"ok": all(one.ok for one in scores), "suites": suites}))
        return
    for one in scores:
        for name, why in one.cases:
            print(f"{'FAIL' if why else 'pass'}  {one.suite}  {name}" + "".join(f"\n      {reason}" for reason in why))
        word = "ok" if one.ok else "TOO LOW"
        print(f"{one.suite}: score {one.score:.2f} ({one.passed} of {len(one.cases)}), "
              f"minimum {one.minimum:.2f}: {word}")


if __name__ == "__main__":
    sys.exit(main())
