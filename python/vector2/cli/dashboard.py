"""Open the local dashboard or print a static project graph."""

import sys
from pathlib import Path

from vector2 import _native
from vector2.cli.dashboard_data import Dashboard, graph as read_graph
from vector2.core.errors import CliError

VIEWS = ("runtime", "traces", "deps", "database", "security")


def dashboard(root: Path, args) -> int:
    """Launch Ratatui or produce a plain text snapshot."""
    if not 20 <= args.width <= 240 or not 8 <= args.height <= 100:
        raise CliError("Choose a dashboard width from 20 to 240 and height from 8 to 100.")
    if not args.once and (not sys.stdin.isatty() or not sys.stdout.isatty()):
        raise CliError("Use an interactive terminal or pass --once.")
    data = Dashboard(root)
    view = VIEWS.index(args.view)
    try:
        if args.once:
            print(_native.draw_dashboard(data.frame(), view, args.width, args.height))
        else:
            _native.run_dashboard(data.frame, view)
    except (OSError, ValueError):
        raise CliError("Dashboard could not open. Check local Pulse storage and terminal access.") from None
    return 0


def graph(root: Path, kind: str) -> int:
    """Print the bounded static dependency or route list without loading the app."""
    try:
        lines = read_graph(root, kind)
    except (OSError, ValueError):
        raise CliError("Cannot inspect the project. Check the directory and local Python sources.") from None
    print("\n".join("".join(ch if ch.isprintable() else " " for ch in line) for line in lines))
    return 0
