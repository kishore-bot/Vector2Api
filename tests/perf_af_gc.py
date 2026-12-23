"""Run the unchanged Test 3 database peer with an isolated GC policy."""

import argparse
from contextlib import asynccontextmanager
import gc
import json
from pathlib import Path
import runpy
import sys
from time import perf_counter_ns


MODES = ("base", "freeze", "threshold")
HIGH_THRESHOLDS = (50_000, 20, 20)


class _GCDiagnostics:
    def __init__(self):
        self.started = [None] * 3
        self.generations = [dict(collections=0, pause_ns=0) for _ in range(3)]

    def record(self, phase, info):
        generation = info["generation"]
        if phase == "start":
            self.started[generation] = perf_counter_ns()
        elif phase == "stop" and (start := self.started[generation]) is not None:
            elapsed = perf_counter_ns() - start
            self.started[generation] = None
            stats = self.generations[generation]
            stats["collections"] += 1
            stats["pause_ns"] += elapsed


def _run_peer(app, args):
    original_serve = app._serve
    diagnostic = _GCDiagnostics() if args.diagnostics else None

    @asynccontextmanager
    async def serve(instance, *positional, **keywords):
        async with original_serve(instance, *positional, **keywords) as server:
            # App.run still controls readiness reporting, signals, and draining.
            # Providers and the listener are up when the original context yields.
            if args.mode == "freeze":
                gc.freeze()
            elif args.mode == "threshold":
                gc.set_threshold(*HIGH_THRESHOLDS)
            if diagnostic is not None:
                gc.callbacks.append(diagnostic.record)
            try:
                print("gc_policy " + json.dumps({
                    "mode": args.mode, "enabled": gc.isenabled(), "frozen_objects": gc.get_freeze_count(),
                    "thresholds": gc.get_threshold(), "diagnostics": args.diagnostics,
                }), file=sys.stderr, flush=True)
                yield server
            finally:
                if diagnostic is not None:
                    gc.callbacks.remove(diagnostic.record)
                    print("gc_diagnostics " + json.dumps({
                        "mode": args.mode, "generations": dict(enumerate(diagnostic.generations)),
                    }), file=sys.stderr, flush=True)

    old_argv = sys.argv
    old_path = sys.path[:]
    app._serve = serve
    try:
        sys.argv = [str(args.peer), *args.peer_args]
        sys.path.insert(0, str(args.peer.parent))
        runpy.run_path(str(args.peer), run_name="__main__")
    finally:
        app._serve = original_serve
        sys.argv = old_argv
        sys.path[:] = old_path


def main(argv=None):
    """Parse the benchmark settings and forward the remaining flags to Test 3."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--mode", required=True, choices=MODES)
    parser.add_argument("--diagnostics", action="store_true", help="log GC totals in a dedicated diagnostic run")
    parser.add_argument("peer", type=Path)
    parser.add_argument("peer_args", nargs=argparse.REMAINDER)
    args = parser.parse_args(argv)
    args.peer = args.peer.resolve()

    from vector2 import App

    _run_peer(App, args)


if __name__ == "__main__":
    main()
