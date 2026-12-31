"""report.py RUN_FOLDER   turns the JSON lines of a run into one Markdown page.

Reads `events.jsonl` (drive.py), `load.jsonl` (the load client) and `samples.jsonl`
(sample.py). Exit code 1 when a line says FAIL. No third-party package.
"""

import json
import sys
from pathlib import Path

BASE = 1.05  # the histogram of the load client
APP_SECONDS = 10.0  # `App(...)` is read within
READY_SECONDS = 60.0  # `vector2 run` listens within
SLOPE_MB_MIN = 1.0  # growth of one worker, over the last two thirds
SLOPE_NEEDS = 300.0  # seconds of samples for a slope that means something
WORSE, SLACK_MS = 1.5, 20.0  # a p99 is "as before" up to WORSE * before + SLACK_MS
NORMAL_SECONDS = 30.0  # normal again within
NORMAL_RUN = 5  # that many good seconds in a row
# The other limits compare the run with itself. These two hold the calm part to
# what was asked for, so a server that is slow all the time does not pass.
ANSWERED, MISSED = 0.9, 0.01  # of the planned requests: answered at least, given up at most
CALM_P99_MS = 1000.0


def lines(path: Path) -> list[dict]:
    if not path.exists():
        return []
    found = []
    for line in path.read_text(encoding="utf-8", errors="replace").splitlines():
        try:
            found.append(json.loads(line))
        except ValueError:
            pass  # a line cut by a kill
    return found


def percentile(hist: dict[int, int], share: float) -> float | None:
    total = sum(hist.values())
    if not total:
        return None
    wanted, seen = max(1, -(-total * share // 1)), 0
    for bucket in sorted(hist):
        seen += hist[bucket]
        if seen >= wanted:
            return BASE ** (bucket + 0.5) / 1000
    return None


def merge(ticks: list[dict], start: float, end: float, groups=("quiet", "loud")):
    """(histogram, outcomes, missed) of the seconds that ended in (start, end]."""
    hist, outcomes, missed = {}, {}, 0
    for tick in ticks:
        if not start < tick["t"] <= end:
            continue
        for name in groups:
            group = tick["groups"][name]
            for bucket, count in group["hist"].items():
                hist[int(bucket)] = hist.get(int(bucket), 0) + count
            for outcome, count in group["n"].items():
                outcomes[outcome] = outcomes.get(outcome, 0) + count
            missed += group["missed"]
    return hist, outcomes, missed


def slope(points: list[tuple[float, float]]) -> float:
    """The line through (seconds, MiB) by least squares, in MiB a minute."""
    n = len(points)
    mean_t = sum(t for t, _ in points) / n
    mean_m = sum(m for _, m in points) / n
    spread = sum((t - mean_t) ** 2 for t, _ in points)
    if not spread:
        return 0.0
    return 60 * sum((t - mean_t) * (m - mean_m) for t, m in points) / spread


def until_normal(ticks: list[dict], ready: float, limit_ms: float, need: int = NORMAL_RUN) -> float | None:
    """Seconds from `ready` to the first of `need` good seconds in a row."""
    good: list[float] = []
    for tick in ticks:
        if tick["t"] <= ready:
            continue
        hist, outcomes, _ = merge([tick], ready, tick["t"])
        p99 = percentile(hist, 0.99)
        fine = p99 is not None and p99 <= limit_ms and set(outcomes) <= {"ok"}
        good = [*good, tick["t"]] if fine else []
        if len(good) == need:
            return max(0.0, good[0] - 1 - ready)
    return None


def ms(value: float | None) -> str:
    return "-" if value is None else f"{value:.1f}"


class Page:
    def __init__(self) -> None:
        self.rows: list[tuple[str, str, str, str]] = []
        self.more: list[str] = []

    def judge(self, what: str, found: str, limit: str, passed: bool | None) -> None:
        verdict = {True: "PASS", False: "FAIL", None: "not judged"}[passed]
        self.rows.append((what, found, limit, verdict))

    def table(self, head: list[str], rows: list[list[str]]) -> None:
        self.more += ["| " + " | ".join(head) + " |", "|" + " --- |" * len(head)]
        self.more += ["| " + " | ".join(row) + " |" for row in rows]
        self.more.append("")

    def text(self, title: str) -> tuple[str, bool]:
        passed = not any(row[3] == "FAIL" for row in self.rows)
        head = [f"# {title}", "", f"**Result: {'PASS' if passed else 'FAIL'}**", "",
                "| Check | Found | Limit | Verdict |", "| --- | --- | --- | --- |"]
        head += [f"| {a} | {b} | {c} | {d} |" for a, b, c, d in self.rows]
        return "\n".join([*head, "", *self.more]) + "\n", passed


def memory(page: Page, samples: list[dict], start: float, end: float, workers: int) -> None:
    before = next((s for s in samples if s["label"] == "before the first request"), None)
    during = [s for s in samples if s["label"] == "" and start <= s["t"] <= end]
    late = [s for s in during if s["t"] >= start + (end - start) / 3]
    series: dict[int, list[tuple[float, float]]] = {}
    for sample in late:
        for one in sample["workers"]:
            series.setdefault(one["pid"], []).append((sample["t"], one["rss_mb"]))
    pids = {one["pid"] for s in [*([before] if before else []), *during] for one in s["workers"]}
    page.judge("workers that were started again", str(max(0, len(pids) - workers)), "0",
               len(pids) <= workers if pids else False)
    first = {one["pid"]: one["rss_mb"] for one in before["workers"]} if before else {}
    last = {one["pid"]: one["rss_mb"] for one in during[-1]["workers"]} if during else {}
    page.more += ["## Memory of each worker", ""]
    slopes = {pid: slope(points) for pid, points in series.items() if len(points) > 1}
    page.table(["worker", "before the first request (MiB)", "at the end (MiB)", "slope (MiB/min)"],
               [[str(n + 1), ms(first.get(pid)), ms(last.get(pid)),
                 f"{slopes[pid]:+.2f}" if pid in slopes else "-"] for n, pid in enumerate(sorted(pids))])
    span = max((p[-1][0] - p[0][0] for p in series.values()), default=0)
    worst = max(slopes.values(), default=None)
    found = "no samples" if worst is None else f"worst worker {worst:+.2f} MiB/min over {span:.0f} s"
    long = worst is not None and span >= SLOPE_NEEDS * 0.9
    page.judge("memory growth (last two thirds)", found if long else f"{found} (too short to judge)",
               f"<= {SLOPE_MB_MIN} MiB/min, at least {SLOPE_NEEDS:.0f} s",
               worst <= SLOPE_MB_MIN if long else None)


def kept_up(page: Page, ticks: list[dict], start: dict, warm: float, calm: float) -> None:
    """The calm part against the rate that was asked for, and a fixed time."""
    hist, outcomes, missed = merge(ticks, warm, calm)
    planned = start.get("rate", 0) * start.get("tenants", 0) * max(0.0, calm - warm)
    answered = sum(outcomes.values())
    page.judge("the calm part keeps up",
               f"{answered} answered, {missed} given up, of {planned:.0f} planned" if planned else "no rate in this run",
               f">= {ANSWERED:.0%} answered and <= {MISSED:.0%} given up",
               answered >= planned * ANSWERED and missed <= planned * MISSED if planned else None)
    p99 = percentile(hist, 0.99)
    page.judge("p99 of the calm part", f"{ms(p99)} ms", f"<= {CALM_P99_MS:.0f} ms",
               None if p99 is None else p99 <= CALM_P99_MS)


def latency(page: Page, ticks: list[dict], times: dict[str, float]) -> None:
    start, calm, stop, ready, end = (times[k] for k in ("start", "calm", "stop", "ready", "end"))
    warm = start + min(30.0, (calm - start) * 0.25)
    settle = min(10.0, (stop - calm) * 0.2)
    before_hist = merge(ticks, calm + settle, stop)[0]
    before = percentile(before_hist, 0.99)
    limit = None if before is None else before * WORSE + SLACK_MS
    normal = None if limit is None else until_normal(ticks, ready, limit, NORMAL_RUN)
    # Half a second past: ticks are a second apart, and the bad one before must stay out.
    after_from = ready + (normal + 0.5 if normal is not None else NORMAL_SECONDS)
    spans = [("all tenants alike", warm, calm), ("loud, before the outage", calm + settle, stop),
             ("during the outage", stop, ready), ("until normal", ready, after_from),
             ("after", after_from, end)]
    rows, found = [], {}
    for name, a, b in spans:
        hist, outcomes, missed = merge(ticks, a, b)
        found[name] = percentile(hist, 0.99)
        rate = sum(outcomes.values()) / (b - a) if b > a else 0
        rows.append([name, f"{max(0, b - a):.0f}", f"{rate:.0f}", ms(percentile(hist, 0.5)),
                     ms(found[name]), str(missed)])
    page.more += ["## Latency", "", "Slow clients are not in these numbers. A time counts from when the "
                  "request was planned. `missed`: planned sends that a late client gave up.", ""]
    page.table(["phase", "seconds", "answers/s", "p50 ms", "p99 ms", "missed"], rows)
    after = found["after"]
    page.judge("p99 after the outage", f"{ms(after)} ms (before {ms(before)}, during "
               f"{ms(found['during the outage'])})", f"<= {ms(limit)} ms",
               None if limit is None else after is not None and after <= limit)
    page.judge("seconds until normal", "never" if normal is None else f"{normal:.0f} s",
               f"<= {NORMAL_SECONDS:.0f} s: {NORMAL_RUN} seconds in a row without a fault and with p99 as before",
               None if limit is None else normal is not None and normal <= NORMAL_SECONDS)
    alike = percentile(merge(ticks, warm, calm, ("quiet",))[0], 0.99)
    beside = percentile(merge(ticks, calm + settle, stop, ("quiet",))[0], 0.99)
    loud = percentile(merge(ticks, calm + settle, stop, ("loud",))[0], 0.99)
    quiet_limit = None if alike is None else alike * WORSE + SLACK_MS
    page.judge("quiet tenants beside the loud one",
               f"p99 {ms(beside)} ms beside, {ms(alike)} ms before; the loud one {ms(loud)} ms",
               f"<= {ms(quiet_limit)} ms",
               None if quiet_limit is None else beside is not None and beside <= quiet_limit)


def errors(page: Page, ticks: list[dict], times: dict[str, float], faults: list[dict]) -> None:
    stop, ready = times["stop"], times["ready"]
    window = (stop - 1, ready + NORMAL_SECONDS)
    spans = {"before": (0, window[0]), "outage and recovery": window, "after": (window[1], float("inf"))}
    counts = {name: merge(ticks, a, b)[1] for name, (a, b) in spans.items()}
    kinds = sorted({kind for one in counts.values() for kind in one})
    page.more += ["## Answers by kind", "", f"Outage and recovery: from the stop of the database until "
                  f"{NORMAL_SECONDS:.0f} s after it was ready.", ""]
    page.table(["kind", *spans], [[k, *(str(counts[n].get(k, 0)) for n in spans)] for k in kinds])

    def total(kind: str) -> int:
        return sum(one.get(kind, 0) for one in counts.values())

    for kind, what in (("wrong", "wrong status or data (also another tenant's)"),
                       ("server_error", "500 and other server errors"),
                       ("transport", "requests without an answer"), ("limited", "429")):
        page.judge(what, str(total(kind)), "0", total(kind) == 0)
    page.judge("503/504 without `Retry-After`", str(total("away_no_retry_after")), "0",
               total("away_no_retry_after") == 0)
    outside = sum(counts[n].get(k, 0) for n in ("before", "after") for k in ("away", "away_no_retry_after"))
    page.judge("503/504 while the database was there", str(outside), "0", outside == 0)
    unsure = sum(counts[n].get("uncertain", 0) for n in ("before", "after"))
    page.judge("502 (commit unknown) while the database was there",
               f"{unsure} (during the outage: {counts['outage and recovery'].get('uncertain', 0)})",
               "0", unsure == 0)
    page.judge("answers that were right", str(total("ok")), "> 0", total("ok") > 0)
    if faults:
        page.more += ["## Examples of faults", ""]
        page.table(["kind", "request", "status", "what came"], [
            [f["outcome"], f["route"], str(f["status"]), "`" + f["detail"].replace("|", "/").replace("\n", " ")
             .replace("`", "'")[:160] + "`"] for f in faults[:30]])


def data(page: Page, check: dict | None, end: dict | None) -> None:
    if check is None or end is None:
        page.judge("data checks", "the run did not reach them", "-", False)
        return
    sums: dict[str, int] = {}
    extra = 0
    for kind, name, count in check["rows"]:
        sums[kind] = sums.get(kind, 0) + count
        if kind == "written":
            extra += max(0, count - len(end["added"].get(name, [])) - end["unknown"].get(name, 0))
    confirmed = sum(len(ids) for ids in end["added"].values())
    lost = sums.get("lost", 0)
    page.judge("confirmed writes that are not there", f"{lost} of {confirmed} confirmed ids", "0",
               confirmed > 0 and lost == 0)
    page.judge("rows that nobody wrote", str(extra), "0", extra == 0)
    page.judge("rows with another tenant's data", str(sums.get("leaks", 0)), "0", not sums.get("leaks"))
    page.judge("half of a command stored", str(sums.get("half_written", 0)), "0", not sums.get("half_written"))
    for kind, what in (("job_pending", "jobs that never ran"), ("event_pending", "events never received")):
        page.judge(what, f"{sums.get(kind, 0)} after {check['drain_seconds']} s", "0", not sums.get(kind))
    page.judge("read again after the run", f"{end['wrong']} wrong, {end['unread']} unread of "
               f"{end['checked'] + end['unread']}", "0", end["checked"] > 0 and not end["wrong"] + end["unread"])
    page.judge("PostgreSQL: too many clients", str(check["too_many_clients"]), "0", not check["too_many_clients"])


def build(folder: Path) -> tuple[str, bool]:
    events = {e["type"]: e for e in lines(folder / "events.jsonl")}
    load = lines(folder / "load.jsonl")
    samples = lines(folder / "samples.jsonl")
    ticks = [line for line in load if line["type"] == "tick"]
    first = next((line for line in load if line["type"] == "start"), None)
    page = Page()
    if "broken" in events:
        page.judge("the run", "stopped: " + events["broken"]["error"].split("\n")[0][:200], "ends", False)
    app = events.get("app")
    title = "Heavy test of Vector2API"
    if app:
        title += (f": {app['features']} features, {app['routes']} routes, {app['tables']} tables, "
                  f"{app['workers']} workers, {app['seconds']} s")
        page.judge("`App(...)` is read", f"{app['app_s']:.2f} s (features imported in "
                   f"{app['import_features_s']:.2f} s)", f"<= {APP_SECONDS:.0f} s", app["app_s"] <= APP_SECONDS)
        page.judge("`vector2 run` listens", f"{app['ready_s']:.2f} s", f"<= {READY_SECONDS:.0f} s",
                   app["ready_s"] <= READY_SECONDS)
    if app and first and ticks and {"db_stop", "db_ready"} <= set(events):
        times = {"start": first["t"], "calm": first["t"] + first["calm"], "stop": events["db_stop"]["t"],
                 "ready": events["db_ready"]["t"],
                 # Later seconds only drain the slow clients.
                 "end": min(ticks[-1]["t"], first["t"] + first["seconds"] + 0.5)}
        memory(page, samples, times["start"], times["end"], app["workers"])
        latency(page, ticks, times)
        kept_up(page, ticks, first, times["start"] + min(30.0, (times["calm"] - times["start"]) * 0.25), times["calm"])
        errors(page, ticks, times, [line for line in load if line["type"] == "fault"])
        opened = [s["connections"] for s in samples if s["connections"] is not None]
        most = app["workers"] * app["pool"] + 5
        page.judge("connections in PostgreSQL", f"at most {max(opened, default=0)}, with {app['workers']} "
                   f"workers and pool = {app['pool']}", f"<= {min(most, app['max_connections'])}",
                   bool(opened) and max(opened) <= min(most, app["max_connections"]))
        cpu = [one["client"]["cpu"] for one in samples
               if one.get("client") and one["client"]["cpu"] is not None]
        workers = [sum(w["cpu"] or 0 for w in s["workers"]) for s in samples if s["label"] == ""]
        page.more += ["## CPU (100 % is one core)", "",
                      f"Workers together: at most {max(workers, default=0):.0f} %. Load client: at most "
                      f"{max(cpu, default=0):.0f} %.", ""]
    else:
        page.judge("the load", "no complete load in this folder", "-", False)
    data(page, events.get("check"), next((line for line in load if line["type"] == "end"), None))
    server = events.get("server_end")
    if server:
        page.judge("the server ends on SIGTERM", f"code {server['code']} after {server['seconds']} s"
                   + (" (it had ended before)" if server["early"] else ""), "code 0",
                   server["code"] == 0 and not server["early"])
    log = folder / "server.log"
    if log.exists():
        text = log.read_text(encoding="utf-8", errors="replace")
        bad = text.count("Traceback (most recent call last)") + text.count("panicked at")
        page.judge("tracebacks and panics in the server log", str(bad), "0", bad == 0)
    return page.text(title)


if __name__ == "__main__":
    if len(sys.argv) != 2:
        print(__doc__, file=sys.stderr)
        sys.exit(2)
    text, good = build(Path(sys.argv[1]))
    print(text)
    sys.exit(0 if good else 1)
