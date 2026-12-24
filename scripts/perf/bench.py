#!/usr/bin/env python3
"""Performance trend check: Vector2API next to FastAPI, on one tiny app (Linux only).

  bench.py run [options]                   measure, write JSON and a Markdown table
  bench.py compare BASELINE CURRENT        warn when Vector2API got slower or bigger

Peers, each with the same answers (checked before any timing):
  vector2-python   the Python host (uvloop), HTTP/1.1 over TLS ([server] http_tcp) and HTTP/3
  vector2-server   `vector build --native` of the declared page, no Python, HTTP/1.1 and HTTP/3
  fastapi          FastAPI on Uvicorn (uvloop, httptools, 1 worker), HTTP/1.1 over TLS, asyncpg

Routes: /bench/hello (plain JSON), /bench/items (a page of 20 rows read by a Python
handler) and /bench/page (the same page declared, answered in Rust).

Every cell (peer, protocol, route, clients) gets a fresh server, so its peak RSS
(VmHWM) is its own. CPU is the server's own (utime + stime of its processes during
the timed run), not PostgreSQL's and not the load tool's. Only the standard library
is used here, so any Python 3.11+ runs this file.
"""

import argparse
import base64
import http.client
import json
import os
import platform
import re
import shutil
import signal
import socket
import ssl
import subprocess
import sys
import tempfile
import time
from dataclasses import dataclass, field
from datetime import datetime, timezone
from pathlib import Path

HERE = Path(__file__).resolve().parent
SCHEMA = 1
ROWS = 1000
SIZE = 20
POOL = 30
REGRESSION = 0.15
PROTOCOLS = {"h1": ("1.1", "HTTP/1.1 over TLS"), "h3": ("3", "HTTP/3")}
ROUTES = {
    "hello": ("/bench/hello", "plain JSON (Python handler)"),
    "items": ("/bench/items", "DB page of 20 rows (Python handler)"),
    "page": ("/bench/page", "DB page of 20 rows (declared, Rust)"),
}


class BenchError(Exception):
    pass


@dataclass
class Peer:
    name: str
    protocols: tuple[str, ...]
    routes: tuple[str, ...]
    command: list[str] = field(default_factory=list)  # "{port}" is replaced
    cwd: Path | None = None
    env: dict[str, str] = field(default_factory=dict)


def log(text: str) -> None:
    print(text, file=sys.stderr, flush=True)


def cursor(id: int) -> str:
    return base64.urlsafe_b64encode(f"{len(str(id))}:{id}".encode()).decode().rstrip("=")


def expected(route: str) -> object:
    if route == "hello":
        return {"message": "Hello, World!"}
    rows = [{"id": i, "name": f"item {i}", "price": i * 7 % 1000} for i in range(ROWS, ROWS - SIZE, -1)]
    return {"rows": rows, "next_cursor": cursor(ROWS - SIZE + 1)}


# --- processes and /proc -----------------------------------------------------------------

def free_port() -> int:
    """A port that is free for both TCP and UDP (HTTP/3 shares the TCP port number)."""
    for _ in range(50):
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as tcp:
            tcp.bind(("127.0.0.1", 0))
            port = tcp.getsockname()[1]
            try:
                with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as udp:
                    udp.bind(("127.0.0.1", port))
            except OSError:
                continue
            return port
    raise BenchError("no free port")


def tree(pid: int) -> list[int]:
    """`pid` and its descendants."""
    children: dict[int, list[int]] = {}
    for entry in os.listdir("/proc"):
        if entry.isdigit():
            try:
                stat = Path(f"/proc/{entry}/stat").read_text()
            except OSError:
                continue
            ppid = int(stat.rsplit(")", 1)[1].split()[1])
            children.setdefault(ppid, []).append(int(entry))
    found, todo = [], [pid]
    while todo:
        current = todo.pop()
        found.append(current)
        todo.extend(children.get(current, []))
    return found


def cpu_ticks(pid: int) -> int:
    total = 0
    for p in tree(pid):
        try:
            fields = Path(f"/proc/{p}/stat").read_text().rsplit(")", 1)[1].split()
        except OSError:
            continue
        total += int(fields[11]) + int(fields[12])  # utime, stime
    return total


def peak_rss_kb(pid: int) -> int:
    total = 0
    for p in tree(pid):
        try:
            for line in Path(f"/proc/{p}/status").read_text().splitlines():
                if line.startswith("VmHWM:"):
                    total += int(line.split()[1])
        except OSError:
            continue
    return total


class Server:
    def __init__(self, peer: Peer, logs: Path, n: int):
        self.peer = peer
        self.port = free_port()
        self.log_path = logs / f"{peer.name}-{n}.log"
        command = [part.replace("{port}", str(self.port)) for part in peer.command]
        env = {**os.environ, **peer.env}
        with open(self.log_path, "wb") as out:
            self.process = subprocess.Popen(command, cwd=peer.cwd, env=env, stdout=out, stderr=subprocess.STDOUT,
                                            stdin=subprocess.DEVNULL, start_new_session=True)

    def tail(self) -> str:
        try:
            return "\n".join(self.log_path.read_text(errors="replace").splitlines()[-25:])
        except OSError:
            return ""

    def wait_ready(self, path: str, seconds: float = 90) -> None:
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline:
            if self.process.poll() is not None:
                raise BenchError(f"{self.peer.name} stopped while starting (exit {self.process.returncode}):\n"
                                 f"{self.tail()}")
            try:
                status, _, _ = get(self.port, path, timeout=2)
                if status == 200:
                    return
            except OSError:
                pass
            time.sleep(0.2)
        raise BenchError(f"{self.peer.name} was not ready in {seconds:.0f} s:\n{self.tail()}")

    def stop(self) -> None:
        if self.process.poll() is None:
            os.killpg(self.process.pid, signal.SIGTERM)
            try:
                self.process.wait(15)
            except subprocess.TimeoutExpired:
                os.killpg(self.process.pid, signal.SIGKILL)
                self.process.wait()


def get(port: int, path: str, timeout: float = 10) -> tuple[int, bytes, dict[str, str]]:
    context = ssl.create_default_context()
    context.check_hostname = False
    context.verify_mode = ssl.CERT_NONE
    connection = http.client.HTTPSConnection("127.0.0.1", port, timeout=timeout, context=context)
    try:
        connection.request("GET", path, headers={"Accept-Encoding": "identity"})
        response = connection.getresponse()
        return response.status, response.read(), {k.lower(): v for k, v in response.getheaders()}
    finally:
        connection.close()


def check_body(peer: str, route: str, body: bytes, how: str) -> None:
    try:
        found = json.loads(body)
    except ValueError:
        found = body[:300]
    if found != expected(route):
        raise BenchError(f"{peer} {ROUTES[route][0]} over {how}: wrong answer.\n"
                         f"  expected {json.dumps(expected(route))[:300]}\n  got      {str(found)[:300]}")


# --- the load tool -------------------------------------------------------------------------

def oha(args: argparse.Namespace, protocol: str, port: int, path: str, clients: int, seconds: float) -> dict:
    command = [args.oha, f"https://localhost:{port}{path}", "-z", f"{seconds:g}s", "-c", str(clients),
               "--http-version", PROTOCOLS[protocol][0], "--no-tui", "--output-format", "json",
               "--disable-compression", "--insecure", "--ipv4", "-w", "-t", "10s"]
    done = subprocess.run(command, capture_output=True, text=True, timeout=seconds + 120)
    if done.returncode != 0:
        raise BenchError(f"oha failed (exit {done.returncode}): {done.stderr.strip()[:500]}")
    return json.loads(done.stdout)


def oha_body(args: argparse.Namespace, protocol: str, port: int, path: str) -> tuple[int, bytes]:
    """One request with `oha --debug`, which prints the response as Rust debug text:
    `Response { status: 200, version: HTTP/3.0, headers: {...}, body: b"..." }`."""
    command = [args.oha, f"https://localhost:{port}{path}", "--debug", "--http-version", PROTOCOLS[protocol][0],
               "--disable-compression", "--insecure", "--ipv4", "-t", "10s"]
    done = subprocess.run(command, capture_output=True, timeout=60)
    text = done.stdout.decode(errors="replace")
    if done.returncode != 0:
        raise BenchError(f"oha --debug failed (exit {done.returncode}): {done.stderr.decode(errors='replace')[:500]}")
    response = text[text.find("Response {"):] if "Response {" in text else ""
    status = re.search(r"^\s*status: (\d{3}),$", response, re.M)
    version = re.search(r"^\s*version: (HTTP/[\d.]+),$", response, re.M)
    body = re.search(r'^\s*body: b"(.*)",$', response, re.M)
    want = "HTTP/3.0" if protocol == "h3" else "HTTP/1.1"
    if not (status and version and body) or version[1] != want:
        raise BenchError(f"oha --debug did not show an {want} response:\n{text[:1500]}")
    # Rust escapes bytes as \" \\ \n \t \xNN, which unicode_escape reads back.
    return int(status[1]), body[1].encode().decode("unicode_escape").encode("latin-1")


def measure(args: argparse.Namespace, server: Server, protocol: str, route: str, clients: int) -> dict:
    path = ROUTES[route][0]
    if args.warmup > 0:
        oha(args, protocol, server.port, path, clients, args.warmup)
    pid = server.process.pid
    before = cpu_ticks(pid)
    report = oha(args, protocol, server.port, path, clients, args.duration)
    after = cpu_ticks(pid)
    if server.process.poll() is not None:
        raise BenchError(f"{server.peer.name} stopped during the run:\n{server.tail()}")
    statuses = {str(k): int(v) for k, v in (report.get("statusCodeDistribution") or {}).items()}
    failures = {str(k): int(v) for k, v in (report.get("errorDistribution") or {}).items()}
    ok = statuses.get("200", 0)
    answered = sum(statuses.values())
    errors = answered - ok + sum(failures.values())
    wall = float((report.get("summary") or {}).get("total") or args.duration)
    percentiles = report.get("latencyPercentiles") or {}

    def ms(name: str) -> float | None:
        value = percentiles.get(name)
        return round(float(value) * 1000, 3) if value is not None else None

    seconds = (after - before) / os.sysconf("SC_CLK_TCK")
    return {
        "peer": server.peer.name, "protocol": protocol, "route": route, "clients": clients,
        "rps": round(ok / wall, 1) if wall > 0 else 0.0,
        "p50_ms": ms("p50"), "p99_ms": ms("p99"),
        "requests": answered, "ok": ok, "errors": errors,
        "statuses": statuses, "error_kinds": failures,
        "peak_rss_mb": round(peak_rss_kb(pid) / 1024, 1),
        "cpu_us_per_request": round(seconds * 1e6 / answered, 1) if answered else None,
        "server_cpu_seconds": round(seconds, 3),
        "wall_seconds": round(wall, 3),
    }


# --- setup ---------------------------------------------------------------------------------

def run(command: list[str], **kwargs) -> str:
    done = subprocess.run(command, capture_output=True, text=True, **kwargs)
    if done.returncode != 0:
        raise BenchError(f"{' '.join(map(str, command))} failed (exit {done.returncode}):\n"
                         f"{done.stdout[-2000:]}{done.stderr[-2000:]}")
    return done.stdout


class LocalPostgres:
    """A throwaway PostgreSQL with trust auth on 127.0.0.1, for local runs. As root it runs in
    a user namespace as nobody, since PostgreSQL refuses to run as root (as tests/postgres.sh)."""

    def __init__(self, bin_dir: Path):
        self.dir = Path(tempfile.mkdtemp(prefix="perf-postgres-"))
        self.process: subprocess.Popen | None = None
        prefix: list[str] = []
        if os.getuid() == 0:
            import pwd
            nobody = pwd.getpwnam("nobody")
            prefix = ["unshare", "--user", f"--map-user={nobody.pw_uid}", f"--map-group={nobody.pw_gid}"]
        run([*prefix, str(bin_dir / "initdb"), "-D", str(self.dir / "data"), "-U", "postgres", "--no-locale",
             "-E", "UTF8", "--no-sync", "--auth=trust"])
        for _ in range(5):
            self.port = free_port()
            log_file = self.dir / "log"
            with open(log_file, "wb") as out:
                self.process = subprocess.Popen(
                    [*prefix, str(bin_dir / "postgres"), "-D", str(self.dir / "data"), "-p", str(self.port),
                     "-c", "listen_addresses=127.0.0.1", "-c", f"unix_socket_directories={self.dir}",
                     "-c", "fsync=off", "-c", "max_connections=200"],
                    stdout=out, stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL)
            deadline = time.monotonic() + 30
            while self.process.poll() is None and time.monotonic() < deadline:
                if b"ready to accept connections" in log_file.read_bytes():
                    return
                time.sleep(0.1)
            self.stop()
        raise BenchError(f"the local PostgreSQL did not start:\n{(self.dir / 'log').read_text(errors='replace')}")

    def stop(self) -> None:
        if self.process is not None and self.process.poll() is None:
            self.process.send_signal(signal.SIGINT)
            try:
                self.process.wait(30)
            except subprocess.TimeoutExpired:
                self.process.kill()

    def remove(self) -> None:
        self.stop()
        shutil.rmtree(self.dir, ignore_errors=True)


def find_pg_bin(given: str | None) -> Path:
    candidates = [Path(given)] if given else []
    if not given:
        if shutil.which("initdb"):
            candidates.append(Path(shutil.which("initdb")).parent)
        candidates += sorted(Path("/usr/lib/postgresql").glob("*/bin"), reverse=True)
    for candidate in candidates:
        if (candidate / "initdb").exists() and (candidate / "postgres").exists():
            return candidate
    raise BenchError("no database given (--db-port) and no PostgreSQL found to start one: give --pg-bin DIR")


def vector_toml(cert: Path, key: Path, db: argparse.Namespace) -> str:
    return (
        "# Written by scripts/perf/bench.py.\n"
        "[server]\n"
        'host = "127.0.0.1"\n'
        f'cert = "{cert}"\n'
        f'key = "{key}"\n'
        "http_tcp = true\n"
        "native = false\n"
        "openapi = false\n"
        'loop = "uvloop"\n'
        # Only in release: release refuses a database that dev would use too.
        "\n[flavors.release.database]\n"
        f'name = "{db.db_name}"\n'
        f'user = "{db.db_user}"\n'
        f'host = "{db.db_host}"\n'
        f"port = {db.db_port}\n"
        f"pool = {POOL}\n"
    )


def versions(args: argparse.Namespace, peers: list[Peer]) -> dict:
    found: dict[str, str] = {"oha": run([args.oha, "--version"]).strip().removeprefix("oha ")}
    script = ("import importlib.metadata as m, sys\n"
              "print('python', sys.version.split()[0])\n"
              "for name in sys.argv[1:]:\n"
              "    try: print(name, m.version(name))\n"
              "    except m.PackageNotFoundError: pass\n")
    found.update(line.split(" ", 1) for line in
                 run([args.vector_python, "-c", script, "vector2api"]).splitlines())
    if any(p.name == "fastapi" for p in peers):
        names = ["fastapi", "starlette", "uvicorn", "uvloop", "httptools", "asyncpg", "pydantic"]
        for line in run([args.fastapi_python, "-c", script, *names]).splitlines():
            name, version = line.split(" ", 1)
            found["fastapi-python" if name == "python" else name] = version
    return found


def machine() -> dict:
    model = ""
    try:
        for line in Path("/proc/cpuinfo").read_text().splitlines():
            if line.startswith("model name"):
                model = line.split(":", 1)[1].strip()
                break
        memory = next(line.split()[1] for line in Path("/proc/meminfo").read_text().splitlines()
                      if line.startswith("MemTotal:"))
    except (OSError, StopIteration):
        memory = "0"
    return {"cpu_model": model, "cpus": os.cpu_count(), "memory_mb": int(memory) // 1024,
            "kernel": platform.release()}


def parse_clients(text: str) -> list[int]:
    try:
        clients = [int(part) for part in text.replace(" ", "").split(",") if part]
    except ValueError:
        raise argparse.ArgumentTypeError(f"clients must be numbers separated by commas, not {text!r}") from None
    if not clients or len(clients) > 8 or any(not 1 <= c <= 1024 for c in clients):
        raise argparse.ArgumentTypeError("clients: 1 to 8 numbers, each 1 to 1024")
    return clients


def parse_seconds(text: str) -> float:
    try:
        value = float(text)
    except ValueError:
        raise argparse.ArgumentTypeError(f"not a number of seconds: {text!r}") from None
    if not 0 <= value <= 600:
        raise argparse.ArgumentTypeError("seconds must be 0 to 600")
    return value


def command_run(args: argparse.Namespace) -> int:
    if not sys.platform.startswith("linux"):
        raise BenchError("Linux only: it reads /proc")
    if args.duration <= 0:
        raise BenchError("--duration must be more than 0")
    protocols = [p for p in args.protocols.split(",") if p]
    if not protocols or any(p not in PROTOCOLS for p in protocols):
        raise BenchError(f"--protocols: a list of {', '.join(PROTOCOLS)}")
    for tool in (args.oha, args.vector_python, args.vector2_server, args.fastapi_python):
        if tool and not os.access(tool, os.X_OK):
            raise BenchError(f"not an executable: {tool}")

    work = Path(args.work or tempfile.mkdtemp(prefix="vector2-perf-")).resolve()
    work.mkdir(parents=True, exist_ok=True)
    logs = work / "logs"
    logs.mkdir(exist_ok=True)
    database = None
    try:
        if args.db_port is None:
            database = LocalPostgres(find_pg_bin(args.pg_bin))
            args.db_host, args.db_port = "127.0.0.1", database.port
            log(f"started a local PostgreSQL on port {database.port}")
        return measure_all(args, protocols, work, logs)
    finally:
        if database is not None:
            database.remove()


def measure_all(args: argparse.Namespace, protocols: list[str], work: Path, logs: Path) -> int:
    cert, key = work / "cert.pem", work / "key.pem"
    run(["openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes",
         "-days", "2", "-subj", "/CN=localhost", "-addext", "subjectAltName=DNS:localhost,IP:127.0.0.1",
         "-keyout", str(key), "-out", str(cert)])
    flavor = {"VECTOR_FLAVOR": "release", "PYTHONDONTWRITEBYTECODE": "1"}
    toml = vector_toml(cert, key, args)

    python_dir = work / "vector2-python"
    python_dir.mkdir(exist_ok=True)
    shutil.copy(HERE / "vector2_app.py", python_dir / "app.py")
    (python_dir / "vector.toml").write_text(toml)
    log(run([args.vector_python, str(HERE / "vector2_host.py"), "seed", str(ROWS)], cwd=python_dir,
            env={**os.environ, **flavor}).strip())

    peers = [Peer("vector2-python", ("h1", "h3"), ("hello", "items", "page"),
                  [args.vector_python, str(HERE / "vector2_host.py"), "serve", "{port}"], python_dir, flavor)]
    if args.vector2_server:
        native_dir = work / "vector2-server"
        native_dir.mkdir(exist_ok=True)
        shutil.copy(HERE / "vector2_native_app.py", native_dir / "app.py")
        (native_dir / "vector.toml").write_text(toml)
        vector = str(Path(args.vector_python).parent / "vector")
        log(run([vector, "build", "--native", "app.py", "--flavor", "release"], cwd=native_dir,
                env={**os.environ, **flavor}).strip())
        peers.append(Peer("vector2-server", ("h1", "h3"), ("page",),
                          [args.vector2_server, ".vector/native/app.manifest", "--port", "{port}"], native_dir,
                          flavor))
    if args.fastapi_python:
        dsn = f"postgresql://{args.db_user}@{args.db_host}:{args.db_port}/{args.db_name}"
        peers.append(Peer("fastapi", ("h1",), ("hello", "items"),
                          [args.fastapi_python, "-m", "uvicorn", "fastapi_app:app", "--app-dir", str(HERE),
                           "--host", "127.0.0.1", "--port", "{port}", "--loop", "uvloop", "--http", "httptools",
                           "--ssl-certfile", str(cert), "--ssl-keyfile", str(key), "--log-level", "warning",
                           "--no-access-log"], work, {"PERF_DB_DSN": dsn}))

    started = datetime.now(timezone.utc)
    results, n = [], 0
    for protocol in protocols:
        for peer in peers:
            if protocol not in peer.protocols:
                continue
            for route in peer.routes:
                for clients in args.clients:
                    n += 1
                    server = Server(peer, logs, n)
                    try:
                        server.wait_ready(ROUTES[peer.routes[0]][0])
                        # Right answers first: a wrong body fails the run before any timing.
                        status, body, headers = get(server.port, ROUTES[route][0])
                        if status != 200:
                            raise BenchError(f"{peer.name} {ROUTES[route][0]}: status {status}: {body[:300]!r}")
                        check_body(peer.name, route, body, "HTTP/1.1")
                        if protocol != "h1":
                            status, body = oha_body(args, protocol, server.port, ROUTES[route][0])
                            if status != 200:
                                raise BenchError(f"{peer.name} {ROUTES[route][0]} over {protocol}: status {status}")
                            check_body(peer.name, route, body, PROTOCOLS[protocol][1])
                        result = measure(args, server, protocol, route, clients)
                        # An HTTP/1.1 server that answers `connection: close` makes every request
                        # pay a new TCP and TLS handshake. Shown in the table, since it rules the numbers.
                        result["http1_keep_alive"] = headers.get("connection", "").lower() != "close"
                    finally:
                        server.stop()
                    log(f"{protocol} {peer.name:15} {route:6} c={clients:<4} {result['rps']:>10} req/s  "
                        f"p99 {result['p99_ms']} ms  errors {result['errors']}  rss {result['peak_rss_mb']} MB  "
                        f"cpu {result['cpu_us_per_request']} us/req")
                    results.append(result)
                    if result["errors"] and os.environ.get("GITHUB_ACTIONS"):
                        kinds = ", ".join(f"{k}: {v}" for k, v in result["error_kinds"].items()) or "non-200 answers"
                        print(f"::warning title=perf errors::{protocol} {peer.name} {route} c={clients}: "
                              f"{result['errors']} errors ({kinds[:300]})", flush=True)

    report = {
        "schema": SCHEMA,
        "commit": os.environ.get("GITHUB_SHA") or git_commit() or "unknown",
        "ref": os.environ.get("GITHUB_REF_NAME", ""),
        "run_id": os.environ.get("GITHUB_RUN_ID", ""),
        "started": started.isoformat(timespec="seconds"),
        "duration": args.duration, "warmup": args.warmup, "clients": args.clients, "protocols": protocols,
        "rows": ROWS, "page_size": SIZE, "pool": POOL, "flavor": "release", "loop": "uvloop",
        "machine": machine(), "versions": versions(args, peers),
        "results": results,
    }
    Path(args.json).write_text(json.dumps(report, indent=2) + "\n")
    Path(args.markdown).write_text(markdown(report))
    log(f"wrote {args.json} and {args.markdown}")
    return 0


def git_commit() -> str:
    try:
        return run(["git", "-C", str(HERE), "rev-parse", "HEAD"]).strip()
    except (BenchError, OSError):
        return ""


# --- Markdown ------------------------------------------------------------------------------

NOTE = (
    "> [!WARNING]\n"
    "> Shared GitHub runners are noisy: other jobs share the machine, and the load tool runs on the\n"
    "> same CPUs as the servers. Read these numbers as a trend between runs of this workflow, not as\n"
    "> proof of speed. The P47 comparison with Go stays separate (see `docs/dev/performance.md`).\n"
)


def fmt(value: object, digits: int = 0) -> str:
    if value is None:
        return "n/a"
    if isinstance(value, float):
        return f"{value:,.{digits}f}"
    return f"{value:,}" if isinstance(value, int) else str(value)


def markdown(report: dict) -> str:
    m, v = report["machine"], report["versions"]
    lines = [
        "## Vector2API performance (trend check)", "", NOTE,
        f"Commit `{report['commit'][:12]}` on `{report['ref'] or 'local'}`. {fmt(report['duration'], 1)} s per cell "
        f"after {fmt(report['warmup'], 1)} s of warmup, a fresh server per cell. Machine: {m['cpu_model'] or '?'}, "
        f"{m['cpus']} CPUs, {m['memory_mb']:,} MB.",
        "",
        f"Versions: Python {v.get('python', '?')}, vector2api {v.get('vector2api', '?')} (flavor release, uvloop), "
        f"oha {v.get('oha', '?')}"
        + (f", FastAPI {v['fastapi']}, Uvicorn {v.get('uvicorn')}, uvloop {v.get('uvloop')}, "
           f"httptools {v.get('httptools')}, asyncpg {v.get('asyncpg')}" if "fastapi" in v else "") + ".",
        "",
        "CPU is the server's own per request (not PostgreSQL's, not the load tool's). Peak RSS is VmHWM of the "
        "server process. Errors are non-200 answers and failed requests.",
        "",
    ]
    for protocol in report["protocols"]:
        rows = [r for r in report["results"] if r["protocol"] == protocol]
        if not rows:
            continue
        lines += [f"### {PROTOCOLS[protocol][1]}", "",
                  "| Route | Peer | Clients | req/s | p50 ms | p99 ms | Errors | Peak RSS MB | CPU µs/req |",
                  "| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |"]
        for routes in (("hello",), ("items", "page")):
            for clients in report["clients"]:
                for r in rows:
                    if r["route"] in routes and r["clients"] == clients:
                        closes = protocol == "h1" and r.get("http1_keep_alive") is False
                        lines.append(
                            f"| {ROUTES[r['route']][1]} | {r['peer']}{' ¹' if closes else ''} | {clients} | "
                            f"{fmt(r['rps'])} | {fmt(r['p50_ms'], 2)} | {fmt(r['p99_ms'], 2)} | "
                            f"{'**' + str(r['errors']) + '**' if r['errors'] else 0} | {fmt(r['peak_rss_mb'], 1)} | "
                            f"{fmt(r['cpu_us_per_request'], 0)} |")
        lines.append("")
    if any(r["protocol"] == "h1" and r.get("http1_keep_alive") is False for r in report["results"]):
        lines += ["¹ This server answers HTTP/1.1 with `connection: close`, so every request opens a new TCP "
                  "connection and TLS session. The load tool keeps connections open where the server allows it.", ""]
    lines += ["FastAPI on Uvicorn has no HTTP/3, so it is only in the HTTP/1.1 table. vector2-server serves "
              "only the declared page: a Python handler cannot run there.", ""]
    return "\n".join(lines)


# --- compare -------------------------------------------------------------------------------

def command_compare(args: argparse.Namespace) -> int:
    lines = ["### Compared with the last successful dev run", ""]
    try:
        old = json.loads(Path(args.baseline).read_text())
    except (OSError, ValueError) as error:
        lines += [f"No baseline to compare with ({error.__class__.__name__}). Nothing is checked this time.", ""]
        Path(args.markdown).write_text("\n".join(lines))
        return 0
    new = json.loads(Path(args.current).read_text())
    if old.get("schema") != new.get("schema") or old.get("duration") != new.get("duration"):
        lines += [f"The baseline was measured another way (schema {old.get('schema')}, "
                  f"{old.get('duration')} s per cell; now {new.get('duration')} s), so it is not compared.", ""]
        Path(args.markdown).write_text("\n".join(lines))
        return 0
    lines.append(f"Baseline: commit `{str(old.get('commit'))[:12]}`, run {old.get('run_id') or '?'}, "
                 f"{old['machine'].get('cpu_model') or '?'} ({old['machine'].get('cpus')} CPUs). "
                 f"Now: {new['machine'].get('cpu_model') or '?'} ({new['machine'].get('cpus')} CPUs).")
    if old["machine"].get("cpu_model") != new["machine"].get("cpu_model"):
        lines.append("The CPU model differs, so a change can come from the machine alone.")
    lines += ["", "| Peer | Protocol | Route | Clients | req/s then | req/s now | Change | RSS MB then | RSS MB now | Change |",
              "| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |"]
    before = {(r["peer"], r["protocol"], r["route"], r["clients"]): r for r in old.get("results", [])}
    warnings = []
    for r in new["results"]:
        if not r["peer"].startswith("vector2"):
            continue
        b = before.get((r["peer"], r["protocol"], r["route"], r["clients"]))
        if b is None or not b.get("rps") or not b.get("peak_rss_mb"):
            continue
        speed = r["rps"] / b["rps"] - 1
        memory = r["peak_rss_mb"] / b["peak_rss_mb"] - 1
        cell = f"{r['peer']} {r['protocol']} {r['route']} c={r['clients']}"
        flags = []
        if speed < -REGRESSION:
            flags.append(f"req/s {speed:+.0%}")
        if memory > REGRESSION:
            flags.append(f"peak RSS {memory:+.0%}")
        if flags:
            warnings.append(f"{cell}: {', '.join(flags)}")
        lines.append(f"| {r['peer']} | {r['protocol']} | {r['route']} | {r['clients']} | {fmt(b['rps'])} | "
                     f"{fmt(r['rps'])} | {'**' if speed < -REGRESSION else ''}{speed:+.0%}"
                     f"{'**' if speed < -REGRESSION else ''} | {fmt(b['peak_rss_mb'], 1)} | {fmt(r['peak_rss_mb'], 1)} | "
                     f"{'**' if memory > REGRESSION else ''}{memory:+.0%}{'**' if memory > REGRESSION else ''} |")
    lines.append("")
    if warnings:
        lines += [f"> [!WARNING]\n> Possible regression (more than {REGRESSION:.0%}) in {len(warnings)} cells. "
                  "Runners are noisy: run the workflow again before acting on it.", ""]
        lines += [f"- {w}" for w in warnings]
        for w in warnings:
            print(f"::warning title=Vector2API performance::{w} (shared runners are noisy; check again)")
    else:
        lines.append(f"No Vector2API cell lost more than {REGRESSION:.0%} req/s or grew more than {REGRESSION:.0%} in RSS.")
    lines.append("")
    Path(args.markdown).write_text("\n".join(lines))
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    r = sub.add_parser("run", help="measure every peer")
    r.add_argument("--vector-python", required=True, help="Python with vector2api installed")
    r.add_argument("--vector2-server", help="the vector2-server executable (leave out to skip that peer)")
    r.add_argument("--fastapi-python", help="Python with scripts/perf/fastapi-requirements.txt (leave out to skip)")
    r.add_argument("--oha", required=True, help="the oha executable")
    r.add_argument("--duration", type=parse_seconds, default=10.0, help="seconds per cell (default 10)")
    r.add_argument("--warmup", type=parse_seconds, default=2.0, help="seconds of warmup per cell (default 2)")
    r.add_argument("--clients", type=parse_clients, default=[1, 8, 64], help="for example 1,8,64")
    r.add_argument("--protocols", default="h1,h3", help="h1, h3 or both (default h1,h3)")
    r.add_argument("--db-host", default="127.0.0.1")
    r.add_argument("--db-port", type=int, help="a PostgreSQL with trust auth; left out: start one with --pg-bin")
    r.add_argument("--db-user", default="postgres")
    r.add_argument("--db-name", default="postgres")
    r.add_argument("--pg-bin", help="folder with initdb and postgres, for a throwaway local server")
    r.add_argument("--work", help="work folder (default: a new temporary one)")
    r.add_argument("--json", default="perf.json")
    r.add_argument("--markdown", default="perf.md")
    c = sub.add_parser("compare", help="warn when Vector2API got slower or bigger than the baseline")
    c.add_argument("baseline")
    c.add_argument("current")
    c.add_argument("--markdown", default="perf-compare.md")
    args = parser.parse_args()
    try:
        return command_run(args) if args.command == "run" else command_compare(args)
    except BenchError as error:
        if os.environ.get("GITHUB_ACTIONS"):
            print(f"::error title=perf::{str(error).splitlines()[0]}", flush=True)
        log(f"perf: {error}")
        return 1


if __name__ == "__main__":
    sys.exit(main())
