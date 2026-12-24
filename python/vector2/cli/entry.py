"""The `vector` command's entry point.

The command module imports the engine. When the engine cannot load (Windows
Application Control can block an unsigned engine file), `vector doctor` still
runs and says why, and every other command stops with one sentence.
"""

import sys


def main(argv: list[str] | None = None) -> int:
    """Run `vector` with `argv` (defaults to sys.argv). Returns an exit code."""
    try:
        from vector2.cli.main import main as run
    except ImportError as error:
        if "_native" not in str(error):
            raise
        args = sys.argv[1:] if argv is None else argv
        if args[:1] == ["doctor"]:
            from vector2.cli.doctor import any_failed, diagnose, report

            checks = diagnose()
            print(report(checks))
            return 1 if any_failed(checks) else 0
        print(
            f"vector: the Vector2API engine cannot load ({error}). "
            "Run `vector doctor` to see what to do.",
            file=sys.stderr,
        )
        return 1
    return run(argv)


if __name__ == "__main__":
    sys.exit(main())
