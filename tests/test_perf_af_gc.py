"""Exercise the P71 GC wrapper without running a live benchmark."""

from contextlib import asynccontextmanager, redirect_stderr
import gc
import io
import json
from pathlib import Path
import sys
from types import SimpleNamespace
import unittest
from unittest.mock import patch

from perf_af_gc import _GCDiagnostics, HIGH_THRESHOLDS, _run_peer


class PerfGCWrapperTests(unittest.TestCase):
    def run_peer(self, mode, diagnostics=False):
        events = []

        class App:
            @asynccontextmanager
            async def _serve(self):
                events.append("started")
                yield "listener"
                self_test.assertEqual(gc.callbacks, [])
                events.append("shutdown")

        self_test = self
        original_serve = App._serve
        peer = Path("app.py")
        args = SimpleNamespace(mode=mode, diagnostics=diagnostics, peer=peer, peer_args=["--lane", "python"])

        async def run(*positional, **keywords):
            self.assertEqual(positional, (str(peer),))
            self.assertEqual(keywords, {"run_name": "__main__"})
            self.assertEqual(sys.argv, [str(peer), "--lane", "python"])
            async with App()._serve() as server:
                self.assertEqual(server, "listener")
                events.append("serving")
                self.assertEqual(len(gc.callbacks), int(diagnostics))
                for callback in gc.callbacks:
                    callback("start", {"generation": 1})
                    callback("stop", {"generation": 1})

        def run_path(*positional, **keywords):
            with self.assertRaises(StopIteration):
                run(*positional, **keywords).send(None)

        stderr = io.StringIO()
        original_argv = sys.argv
        original_path = sys.path[:]
        was_enabled = gc.isenabled()
        gc.disable()
        try:
            with (patch("perf_af_gc.runpy.run_path", run_path), patch.object(gc, "callbacks", []),
                  patch.object(gc, "freeze", side_effect=lambda: events.append("freeze")),
                  patch.object(gc, "set_threshold", side_effect=lambda *values: events.append(values)),
                  patch("perf_af_gc.perf_counter_ns", side_effect=[100, 150]), redirect_stderr(stderr)):
                _run_peer(App, args)
        finally:
            if was_enabled:
                gc.enable()
        self.assertIs(App._serve, original_serve)
        self.assertIs(sys.argv, original_argv)
        self.assertEqual(sys.path, original_path)
        return events, stderr.getvalue().splitlines()

    def test_policies_change_after_startup_without_diagnostics(self):
        choices = {"base": [], "freeze": ["freeze"], "threshold": [HIGH_THRESHOLDS]}
        for mode, policy_events in choices.items():
            with self.subTest(mode=mode):
                events, logs = self.run_peer(mode)
                self.assertEqual(events, ["started", *policy_events, "serving", "shutdown"])
                self.assertEqual(len(logs), 1)
                self.assertFalse(json.loads(logs[0].removeprefix("gc_policy "))["diagnostics"])

    def test_diagnostics_report_totals_and_remove_their_callback_before_teardown(self):
        events, logs = self.run_peer("base", diagnostics=True)
        self.assertEqual(events, ["started", "serving", "shutdown"])
        result = json.loads(logs[1].removeprefix("gc_diagnostics "))
        self.assertEqual(result["generations"], {
            "0": {"collections": 0, "pause_ns": 0},
            "1": {"collections": 1, "pause_ns": 50},
            "2": {"collections": 0, "pause_ns": 0},
        })

    def test_diagnostics_keep_fixed_totals_for_each_generation(self):
        diagnostic = _GCDiagnostics()
        with patch("perf_af_gc.perf_counter_ns", side_effect=[10, 15, 20, 60, 65, 90]):
            diagnostic.record("stop", {"generation": 0})
            for generation in (0, 2, 0):
                diagnostic.record("start", {"generation": generation})
                diagnostic.record("stop", {"generation": generation})
        self.assertEqual(diagnostic.generations, [
            {"collections": 2, "pause_ns": 30},
            {"collections": 0, "pause_ns": 0},
            {"collections": 1, "pause_ns": 40},
        ])


if __name__ == "__main__":
    unittest.main()
