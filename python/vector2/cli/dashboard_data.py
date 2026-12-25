"""Bounded view data for the local Pulse terminal dashboard."""

import json
from collections import Counter, defaultdict, deque
from pathlib import Path
from time import monotonic, time

from vector2.devtools.guard import store as guard_store
from vector2.devtools.mcp import project as mcp_project
from vector2.runtime import pulse_store
from vector2.runtime.pulse_live import CACHE_FIELDS

_RECORDS = 256
_TRACES = 12
_GRAPH_ROWS = 128
_GUARD_EVENTS = 12
_PROJECT_SECONDS = 10


def _graph(project: dict, kind: str) -> list[str]:
    architecture = project["architecture"]
    if kind == "deps":
        lines = [f"{edge['from']} -> {edge['to']}" for edge in architecture["dependencies"]]
        connected = {name for edge in architecture["dependencies"] for name in edge.values()}
        for event in project.get("events", []):
            unit = event["unit"]
            if event["kind"] == "publishes":
                lines.append(f"{unit} publishes {event['event']}")
            else:
                lines.append(f"{unit}.{event['listener']} listens to {event['event']}")
            connected.add(unit)
        lines.extend(unit["name"] for unit in project["units"] if unit["name"] not in connected)
        for cache in project.get("cached_methods", ()):
            ttl = cache["ttl_seconds"]
            duration = f"{ttl:g}s" if ttl is not None else "unavailable"
            tags = ", ".join(cache["tags"]) or "none"
            lines.append(f"{cache['name']}  cached  TTL {duration}  tags {tags}")
    else:
        lines = [f"{unit['name']} -> {operation['name']} ({operation['kind']})"
                 + ("" if operation["kind"] == "job" else
                    f"  {operation['method'] or '?'} {operation['path'] or '(path unavailable)'}")
                 for unit in project["units"] for operation in unit["operations"]]
    lines.extend(f"Transport  {name}" for name in project.get("transports", ()))
    if exports := project.get("exports"):
        lines.append(f"Exports  {', '.join(exports)}")
    if project.get("native_extensions"):
        lines.append("Native extensions  trusted ABI 1.0")
    if project.get("agent_streams"):
        lines.append("Agents  streaming handlers")
    if project.get("model_gateway"):
        lines.append("Model gateway  tenant and user quotas")
    if project.get("retrieval"):
        lines.append("Retrieval  tenant-scoped pgvector")
    lines.sort()
    omitted = max(0, len(lines) - _GRAPH_ROWS + 2)
    lines = lines[:_GRAPH_ROWS - 2] or ["No declarations found."]
    if omitted:
        lines.append(f"{omitted} more rows omitted.")
    if not architecture["complete"]:
        lines.append("Static inspection skipped some project files.")
    return lines


def graph(root: Path, kind: str) -> list[str]:
    """Print a bounded static dependency or route-declaration graph."""
    if kind not in ("deps", "routes"):
        raise ValueError("Choose the deps or routes graph.")
    return _graph(mcp_project.inspect_project(root, include_routes=kind == "routes"), kind)


def _trace(record: dict) -> dict:
    route = record["route"] or "(unmatched)"
    if mcp_project._private_name(route):
        route = "<redacted>"
    status = record["status"] if record["status"] is not None else "-"
    label = f"{route}  {status}  {record['outcome']}  {record['duration_ns'] / 1e6:.3f} ms"

    # Keep the first span for each ID. Parent links in damaged records may
    # refer to missing spans or contain cycles, so visit each span at most once.
    spans = {}
    for span in record["spans"]:
        spans.setdefault(span["id"], span)
    children = defaultdict(list)
    for span_id, span in spans.items():
        parent = span["parent"] if span["parent"] in spans else None
        children[parent].append((span["start_ns"], span_id,
                                 f"{span['kind']}  {span['duration_ns'] / 1e6:.3f} ms"))
    for event in record["events"]:
        parent = event["parent"] if event["parent"] in spans else None
        children[parent].append((event["at_ns"], None, f"* {event['kind']}  +{event['at_ns'] / 1e6:.3f} ms"))
    for siblings in children.values():
        siblings.sort(key=lambda item: item[0])

    lines, visited = [], set()
    roots = children[None] + [(0, span_id, f"{span['kind']}  {span['duration_ns'] / 1e6:.3f} ms")
                              for span_id, span in spans.items()]
    stack = [(0, item) for item in reversed(roots)]
    while stack:
        depth, (_, span_id, message) = stack.pop()
        if span_id in visited:
            continue
        lines.append("  " * min(depth, 16) + message)
        if span_id is not None:
            visited.add(span_id)
            stack.extend((depth + 1, item) for item in reversed(children[span_id]))
    return {"label": label, "lines": lines or ["No spans or events retained."]}


def _guard_events(root: Path) -> list[str]:
    try:
        events = guard_store.activity(root)
    except (OSError, ValueError):
        return ["Guard activity unavailable. Check the local Guard state."]
    lines = []
    for event in reversed(events[-_GUARD_EVENTS:]):
        codes = " ".join(event["codes"])
        line = f"{event['timestamp']}  {event['decision']}  {event['stage']}/{event['action']}"
        lines.append(f"{line}  {codes}" if codes else line)
    return lines or ["No Guard activity recorded."]


def _summary(workers: list[dict], field: str, unit: str, scale: float = 1) -> str:
    samples = [worker[field] for worker in workers if worker[field] is not None]
    if not samples:
        return "unavailable"
    suffix = f" ({len(samples)}/{len(workers)} workers)" if len(samples) < len(workers) else ""
    return f"{sum(samples) / scale:.2f}{unit}{suffix}"


class Dashboard:
    """Read local Pulse and Guard state and keep a bounded request-rate history."""

    def __init__(self, root: Path):
        self.root = root
        self._rates = deque(maxlen=60)
        self._sample = ()
        self._deps = []
        self._refresh_project = 0.0

    def _live(self, notice: list[str]) -> list[dict]:
        try:
            workers = pulse_store.read_live(self.root)
        except pulse_store.PulseStoreBusy as error:
            notice.append(str(error))
            return []
        except pulse_store.PulseStoreError:
            notice.append("Live Pulse metrics unavailable. Check the local Pulse store.")
            return []
        now = time()
        fresh = [worker for worker in workers if 0 <= now - worker["updated_at"] <= pulse_store._LIVE_TTL]
        if len(fresh) != len(workers):
            notice.append(f"{len(workers) - len(fresh)} stale worker samples omitted.")
        if not fresh:
            notice.append("No current worker samples. Run a server with Pulse persistence enabled.")
        return fresh

    def frame(self) -> str:
        """Return a JSON frame for the terminal renderer."""
        notice = []
        workers = self._live(notice)
        try:
            records = pulse_store.read_records(self.root, limit=_RECORDS)
        except pulse_store.PulseStoreBusy as error:
            records = []
            if str(error) not in notice:
                notice.append(str(error))
        except pulse_store.PulseStoreError:
            records = []
            notice.append("Retained traces unavailable. Check the local Pulse store.")

        # Repainting the same worker sample does not advance the sparkline.
        sample = tuple(sorted((row["session"], row["updated_at"]) for row in workers))
        rate_samples = [row["requests_per_second"] for row in workers if row["requests_per_second"] is not None]
        if not rate_samples:
            self._rates.clear()
        elif sample != self._sample:
            self._rates.append(round(min(sum(rate_samples) * 1000, 2**64 - 1)))
        self._sample = sample

        runtime, database = [], []
        counts = Counter(record["outcome"] for record in records)
        security = []
        if workers:
            runtime.extend([
                f"Workers  {len(workers)}",
                f"Request rate  {_summary(workers, 'requests_per_second', ' req/s')}",
                f"Process CPU  {_summary(workers, 'cpu_percent', '%')}",
                f"Process RSS  {_summary(workers, 'rss_bytes', ' MiB', 2**20)}",
                f"In flight  {sum(row['in_flight'] for row in workers)}    "
                f"Queue depth  {sum(row['queue_depth'] for row in workers)}",
                f"Served  {sum(row['served'] for row in workers)}    "
                f"Shed  {sum(row['shed'] for row in workers)}    "
                f"Cancelled  {sum(row['cancelled'] for row in workers)}",
                f"Trace drops  {sum(row['dropped'] for row in workers)}    "
                f"Trace overwrites  {sum(row['overwritten'] for row in workers)}",
            ])
            if all("transport" in row for row in workers):
                connections = sum(row["transport"]["http3_connections"] for row in workers)
                tasks = sum(row["transport"]["network_tasks"] for row in workers)
                runtime.append(f"HTTP/3 connections  {connections}    Network tasks  {tasks}")
            caches = [row["cache"] for row in workers if "cache" in row]
            if caches:
                hits, misses, waits, evictions, size = (sum(cache[key] for cache in caches) for key in CACHE_FIELDS)
                runtime.append(f"Cache  hits {hits}  misses {misses}  shared waits {waits}  "
                               f"evictions {evictions}  bytes {size}")
            for index, row in enumerate(sorted(workers, key=lambda worker: worker["session"]), 1):
                if (pool := row["pool"]) is not None:
                    database.append(f"Worker {index}  in use {pool['in_use']}/{pool['capacity']}  "
                                    f"waiting {pool['waiting']}  oldest lease {pool['oldest_ms']} ms  "
                                    f"timeouts {pool['timeouts']}")
            if (shed := sum(row["shed"] for row in workers)):
                noun = "request" if shed == 1 else "requests"
                security.append(f"Live worker counters  {shed} {noun} shed")
        if records:
            durations = sorted(record["duration_ns"] for record in records)
            index = (99 * len(durations) + 99) // 100 - 1
            runtime.append(f"Retained trace p99 (latest {len(durations)})  {durations[index] / 1e6:.3f} ms")
            for key, label in (("overload", "overloads"), ("deadline", "deadlines"), ("error", "failures")):
                if counts[key]:
                    security.append(f"Latest {len(records)} retained traces  {counts[key]} {label}")
        security.extend(_guard_events(self.root))

        now = monotonic()
        if now >= self._refresh_project:
            try:
                self._deps = graph(self.root, "deps")
            except (OSError, ValueError):
                self._deps = ["Static project graph unavailable. Check the project directory."]
            self._refresh_project = now + _PROJECT_SECONDS

        return json.dumps({
            "runtime": runtime or ["No Pulse runtime data available."],
            "traces": [_trace(record) for record in reversed(records[-_TRACES:])],
            "deps": self._deps,
            "database": database or ["No live database pool samples."],
            "security": security,
            "rates": list(self._rates),
            "notice": notice,
        }, ensure_ascii=False, separators=(",", ":"))
