"""Exercise the fixed benchmark design and verdicts without a live server."""

import errno
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from collections import Counter
from unittest.mock import Mock, patch

from perf_af_runner import CLIENT_COUNTS, PAIRS, build_tool, cgroup_pids, load_server_pid, plan, score, wait_for_empty_cgroup


def sample_rows(cpu_changes, memory_change=0, throughput_change=0):
    for clients in CLIENT_COUNTS:
        for pair, cpu_change in enumerate(cpu_changes, start=1):
            for variant in ("baseline", "candidate"):
                candidate = variant == "candidate"
                yield {
                    "pair": pair, "variant": variant, "clients": clients, "valid": True,
                    "cpu_us_per_request": 100 + candidate * cpu_change,
                    "memory_bytes": 100 + candidate * memory_change,
                    "rps": 100 + candidate * throughput_change,
                    "p99_ms": 100,
                }


class PerfRunnerTests(unittest.TestCase):
    def test_plan_alternates_first_variant_with_five_full_pairs(self):
        trials = list(plan())
        self.assertEqual(len(trials), PAIRS * len(CLIENT_COUNTS) * 2)
        self.assertEqual(set(Counter(trials).values()), {1})
        for first, second in zip(trials[::2], trials[1::2]):
            self.assertEqual(first[:2], second[:2])
            self.assertEqual(first[2], "baseline" if first[0] % 2 else "candidate")
            self.assertNotEqual(first[2], second[2])

    def test_cpu_objective_requires_median_and_four_improved_pairs(self):
        for changes, verdict in (([-3, -4, -5, -3, 2], "improvement"),
                                 ([-3, -4, -5, 0, 2], "unchanged"),
                                 ([-3, -4, -1, -2, 2], "unchanged")):
            with self.subTest(changes=changes):
                by_clients = score(sample_rows(changes), "cpu")
                self.assertEqual(by_clients[8]["verdict"], verdict)

    def test_memory_objective_and_repeatable_guardrail_regressions(self):
        for memory, throughput, verdict in ((-5, -3, "improvement"),
                                            (-4, 0, "unchanged"),
                                            (-7, -4, "regression")):
            with self.subTest(memory=memory, throughput=throughput):
                rows = sample_rows([0] * PAIRS, memory_change=memory, throughput_change=throughput)
                self.assertEqual(score(rows, "memory")[64]["verdict"], verdict)
        rows = list(sample_rows([-5] * PAIRS))
        next(row for row in rows if row["variant"] == "candidate")["p99_ms"] = 180
        self.assertEqual(score(rows, "cpu")[1]["verdict"], "improvement")

    def test_invalid_trial_excludes_its_pair_from_a_verdict(self):
        rows = list(sample_rows([-5] * PAIRS))
        rows[0]["valid"] = False
        result = score(rows, "cpu")
        self.assertEqual(result[1]["valid_pairs"], 4)
        self.assertEqual(result[1]["verdict"], "inconclusive")
        self.assertEqual(result[8]["verdict"], "improvement")

    def test_retry_replaces_both_trials_without_mixing_attempts(self):
        rows = list(sample_rows([-5] * PAIRS))
        rows[0]["valid"] = False
        rows.append(dict(rows[0], attempt=2, valid=True, cpu_us_per_request=500))
        self.assertEqual(score(rows, "cpu")[1]["verdict"], "inconclusive")
        rows.append(dict(rows[1], attempt=2, cpu_us_per_request=400))
        result = score(rows, "cpu")[1]
        self.assertEqual(result["selected_attempts"], {1: 2, 2: 1, 3: 1, 4: 1, 5: 1})
        self.assertEqual(result["metrics"]["cpu_us_per_request"]["paired_improvement_percent"][0], 20)

    def test_threshold_uses_change_between_medians(self):
        rows = list(sample_rows([0] * PAIRS))
        for row in rows:
            pair = row["pair"] - 1
            values = [100, 200, 300, 400, 500] if row["variant"] == "baseline" else [95, 190, 295, 380, 475]
            row["cpu_us_per_request"] = values[pair]
        result = score(rows, "cpu")[1]
        self.assertEqual(result["metrics"]["cpu_us_per_request"]["improved_pairs"], PAIRS)
        self.assertAlmostEqual(result["metrics"]["cpu_us_per_request"]["median_improvement_percent"], 5 / 3)
        self.assertEqual(result["verdict"], "unchanged")

    def test_process_filter_distinguishes_tools_from_shell_mentions(self):
        for cmdline, expected in ((b"/bin/bash\0-c\0pgrep -af 'cargo|pytest|rustc|maturin'\0", None),
                                  (b"/bin/python3.15\0-B\0-m\0pytest\0tests\0", "pytest"),
                                  (b"/bin/python3.15\0-W\0ignore\0-m\0pytest\0tests\0", "pytest"),
                                  (b"/bin/python3.15\0/tmp/venv/bin/maturin\0build\0", "maturin"),
                                  (b"/usr/bin/cargo\0test\0", "cargo")):
            with self.subTest(cmdline=cmdline), patch("perf_af_runner.Path.read_bytes", return_value=cmdline):
                self.assertEqual(build_tool(101), expected)

    def test_cgroup_membership_tolerates_gone_and_threaded_children(self):
        present = Mock()
        present.read_text.return_value = "120\n"
        removed = Mock()
        removed.read_text.side_effect = FileNotFoundError(errno.ENOENT, "gone")
        threaded = Mock()
        threaded.read_text.side_effect = OSError(errno.EOPNOTSUPP, "threaded")
        cgroup = Mock()
        cgroup.rglob.return_value = (present, removed, threaded)
        self.assertEqual(cgroup_pids(cgroup), {"120"})

    def test_cgroup_must_drain_between_trials(self):
        with patch("perf_af_runner.cgroup_populated", side_effect=(True, False)), patch("perf_af_runner.time.sleep"):
            wait_for_empty_cgroup("/test")
        with patch("perf_af_runner.cgroup_populated", return_value=True), patch(
            "perf_af_runner.time.monotonic", side_effect=(0, 6),
        ):
            with self.assertRaisesRegex(RuntimeError, "still contains processes"):
                wait_for_empty_cgroup("/test")

    def test_container_payload_pid_must_belong_to_its_cgroup(self):
        pidfile = Mock()
        pidfile.read_text.side_effect = FileNotFoundError
        self.assertEqual(load_server_pid(pidfile, 101, None), "101")
        pidfile.read_text.side_effect = None
        pidfile.read_text.return_value = "120\n"
        with patch("perf_af_runner.cgroup_pids", return_value={"120"}):
            self.assertEqual(load_server_pid(pidfile, 101, "/test"), "120")
            with self.assertRaisesRegex(RuntimeError, "within the benchmark cgroup"):
                load_server_pid(pidfile, 101, None)
            pidfile.read_text.return_value = "121\n"
            with self.assertRaisesRegex(RuntimeError, "within the benchmark cgroup"):
                load_server_pid(pidfile, 101, "/test")

    @unittest.skipUnless(sys.platform == "linux", "PGO wheel builds run on Linux")
    def test_pgo_build_keeps_profile_paths_and_modes_separate(self):
        script = Path(__file__).with_name("perf_af_pgo.sh")
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            maturin = root / "maturin"
            maturin.write_text('#!/bin/sh\nprintf "%s\\n" "$CARGO_ENCODED_RUSTFLAGS" "$@"\n')
            maturin.chmod(0o700)
            env = {**os.environ, "PATH": f"{root}{os.pathsep}{os.environ['PATH']}"}
            wheels = root / "wheel output"
            for mode, path in (("generate", root / "raw profiles"), ("use", root / "merged profile.profdata")):
                with self.subTest(mode=mode):
                    command = ["bash", script, mode, root, sys.executable, path, wheels]
                    if mode == "use":
                        missing = subprocess.run(command, env=env, text=True, capture_output=True)
                        self.assertEqual(missing.returncode, 2)
                        path.write_bytes(b"merged fixture")
                    result = subprocess.run(command, env=env, text=True, capture_output=True, check=True)
                    flags, *args = result.stdout.split("\n")
                    expected = [f"-Cprofile-{mode}={path}"]
                    if mode == "use":
                        expected.append("-Cllvm-args=-pgo-warn-missing-function")
                    self.assertEqual(flags.split("\x1f"), expected)
                    self.assertEqual(args[:-1], ["build", "--release", "--locked", "--offline", "--interpreter",
                                                sys.executable, "--out", str(wheels)])
