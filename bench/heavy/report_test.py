"""Tests of the calculations of report.py on a small saved run: `python -I report_test.py`."""

import json
import shutil
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import report  # noqa: E402

SAVED = HERE / "testdata"


def bucket(milliseconds: float) -> int:
    from math import log

    return int(log(milliseconds * 1000) / log(report.BASE))


def tick(t: float, p: float, **counts) -> dict:
    group = {"n": counts or {"ok": 10}, "hist": {str(bucket(p)): 10}, "missed": 0}
    return {"type": "tick", "t": t, "groups": {"quiet": group, "loud": {"n": {}, "hist": {}, "missed": 0}}}


class Numbers(unittest.TestCase):
    def test_percentile_is_the_bucket_of_that_share(self):
        hist = {bucket(1): 98, bucket(100): 2}
        self.assertAlmostEqual(report.percentile(hist, 0.5), 1, delta=0.06)
        self.assertAlmostEqual(report.percentile(hist, 0.99), 100, delta=6)
        self.assertIsNone(report.percentile({}, 0.5))

    def test_merge_takes_only_the_seconds_inside(self):
        ticks = [tick(1, 1), tick(2, 1, ok=3, away=2), tick(3, 1)]
        _, outcomes, _ = report.merge(ticks, 1, 2)
        self.assertEqual(outcomes, {"ok": 3, "away": 2})

    def test_slope_is_in_mib_a_minute(self):
        points = [(t, 100 + t / 60 * 2) for t in range(0, 600, 10)]
        self.assertAlmostEqual(report.slope(points), 2)
        self.assertEqual(report.slope([(1, 5), (1, 9)]), 0)

    def test_normal_again_needs_good_seconds_in_a_row(self):
        ticks = [tick(11, 500), tick(12, 1), tick(13, 1, ok=9, away=1), *(tick(t, 1) for t in range(14, 20))]
        self.assertEqual(report.until_normal(ticks, 10, 30, need=5), 3)
        self.assertIsNone(report.until_normal(ticks[:5], 10, 30, need=5))


class Saved(unittest.TestCase):
    """A run of 100 s: calm until 20, the database away from 50 to 70, one wrong answer."""

    def setUp(self):
        self.folder = Path(tempfile.mkdtemp())
        for name in ("events.jsonl", "load.jsonl", "samples.jsonl"):
            shutil.copy(SAVED / name, self.folder / name)

    def tearDown(self):
        shutil.rmtree(self.folder)

    def rows(self) -> tuple[dict[str, str], str, bool]:
        text, passed = report.build(self.folder)
        rows = {}
        for line in text.splitlines():
            cells = [c.strip() for c in line.strip("|").split("|")]
            if len(cells) == 4 and cells[3] in ("PASS", "FAIL", "not judged"):
                rows[cells[0]] = f"{cells[3]}: {cells[1]}"
        return rows, text, passed

    def test_each_point_is_judged(self):
        rows, text, passed = self.rows()
        self.assertFalse(passed)
        self.assertIn("**Result: FAIL**", text)
        self.assertEqual(rows["wrong status or data (also another tenant's)"], "FAIL: 1")
        self.assertEqual(rows["503/504 without `Retry-After`"], "PASS: 0")
        self.assertEqual(rows["503/504 while the database was there"], "PASS: 0")
        self.assertTrue(rows["seconds until normal"].startswith("PASS: 2 s"))
        self.assertTrue(rows["p99 after the outage"].startswith("PASS"))
        self.assertTrue(rows["quiet tenants beside the loud one"].startswith("PASS"))
        self.assertTrue(rows["memory growth (last two thirds)"].startswith("not judged"))
        self.assertEqual(rows["confirmed writes that are not there"], "FAIL: 2 of 10 confirmed ids")
        self.assertEqual(rows["jobs that never ran"], "PASS: 0 after 1.0 s")
        self.assertIn("| worker |", text)

    def calm(self, start: dict, change=None) -> dict[str, str]:
        """The rows, with `start` in the first line and `change` on each calm second."""
        path = self.folder / "load.jsonl"
        load = [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines()]
        load[0] |= start
        for line in load:
            if change and line["type"] == "tick" and line["t"] <= 1020:
                change(line["groups"]["quiet"])
        path.write_text("".join(json.dumps(one) + "\n" for one in load), encoding="utf-8")
        return self.rows()[0]

    def test_a_calm_part_that_is_kept_up_with_passes(self):
        rows = self.calm({"rate": 10, "tenants": 1})
        self.assertTrue(rows["the calm part keeps up"].startswith("PASS"), rows)
        self.assertTrue(rows["p99 of the calm part"].startswith("PASS"), rows)

    def test_a_slow_server_does_not_pass_because_it_is_evenly_slow(self):
        rows = self.calm({"rate": 100, "tenants": 1})
        self.assertTrue(rows["the calm part keeps up"].startswith("FAIL"), rows)
        rows = self.calm({"rate": 10}, lambda quiet: quiet.update(missed=2))
        self.assertTrue(rows["the calm part keeps up"].startswith("FAIL"), rows)
        rows = self.calm({}, lambda quiet: quiet.update(missed=0, hist={str(bucket(3000)): 10}))
        self.assertTrue(rows["p99 of the calm part"].startswith("FAIL"), rows)

    def test_a_run_that_does_not_say_its_rate_is_not_judged_by_it(self):
        self.assertTrue(self.calm({})["the calm part keeps up"].startswith("not judged"))

    def test_a_folder_without_a_load_fails(self):
        (self.folder / "load.jsonl").unlink()
        rows, _, passed = self.rows()
        self.assertFalse(passed)
        self.assertTrue(rows["the load"].startswith("FAIL"))

    def test_a_cut_line_is_passed_over(self):
        with open(self.folder / "samples.jsonl", "a", encoding="utf-8") as file:
            file.write('{"type": "sam')
        self.assertEqual(len(report.lines(self.folder / "samples.jsonl")), 11)


def save() -> None:
    """Writes the saved run again: `python -I report_test.py save`."""
    SAVED.mkdir(exist_ok=True)
    events = [
        {"type": "app", "t": 990, "features": 5, "routes": 25, "tables": 5, "workers": 2, "pool": 10,
         "max_connections": 300, "seconds": 100, "import_features_s": 0.2, "app_s": 0.05, "ready_s": 1.5},
        {"type": "db_stop", "t": 1050}, {"type": "db_ready", "t": 1070},
        {"type": "check", "t": 1105, "drain_seconds": 1.0, "too_many_clients": 0,
         "rows": [["written", "orders000", 8], ["lost", "orders000", 2], ["leaks", "orders000", 0], ["job_pending", "orders000", 0]]},
        {"type": "server_end", "t": 1106, "code": 0, "seconds": 0.2, "early": False},
    ]
    load = [{"type": "start", "t": 1000, "seconds": 100, "calm": 20}]
    for t in range(1001, 1101):
        if 1050 < t <= 1070:
            load.append(tick(t, 2000, away=10))
        elif t in (1071, 1072):
            load.append(tick(t, 300))
        else:
            load.append(tick(t, 2))
    load.append({"type": "fault", "t": 1030, "outcome": "wrong", "route": "plain one", "status": 200,
                 "detail": "tenant t1 got the row t2/s4"})
    load[30]["groups"]["quiet"]["n"] = {"ok": 9, "wrong": 1}
    load.append({"type": "end", "t": 1101, "checked": 12, "wrong": 0, "unread": 0,
                 "added": {"orders000": list(range(10))}, "unknown": {"orders000": 1}})
    samples = [{"type": "sample", "t": t, "label": "before the first request" if t == 999 else "",
                "workers": [{"pid": 7, "rss_mb": 100.0, "cpu": 5.0}, {"pid": 8, "rss_mb": 101.0, "cpu": 5.0}],
                "supervisor": None, "client": {"pid": 9, "rss_mb": 20.0, "cpu": 30.0}, "connections": 12}
               for t in [999, *range(1000, 1100, 10)]]
    for name, found in (("events", events), ("load", load), ("samples", samples)):
        text = "".join(json.dumps(one) + "\n" for one in found)
        (SAVED / f"{name}.jsonl").write_text(text, encoding="utf-8", newline="\n")


if __name__ == "__main__":
    if sys.argv[1:] == ["save"]:
        save()
    else:
        unittest.main()
