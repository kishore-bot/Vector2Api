"""drive.py MINUTES [FEATURES] [WORKERS]   (in Linux; `run.sh` calls it with PY)

One run of the heavy test: make the app, start PostgreSQL and the app, send the load,
stop PostgreSQL for a while in the middle, check the data and write `report.md`.

Settings (environment): LOAD (the built load client), V2_HEAVY_WORK, RATE (requests a
second of a quiet tenant, 100), CLIENTS (connections of a quiet tenant, 4), OUTAGE (20),
SEED (1), POOL (10), PG_MAX (300), PG_ARGS (settings of PostgreSQL, such as
"log_autovacuum_min_duration=0 shared_buffers=1GB"), PG_IMAGE, PORT (a free one).
"""

import contextlib
import fcntl
import json
import os
import shutil
import signal
import socket
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import pg  # noqa: E402
import report  # noqa: E402
from sample import Sampler  # noqa: E402

MARKER = ".v2-heavy"
VECTOR = [sys.executable, "-m", "vector2"]
# Imports all but `app`, then `app` alone: that is the time `App(...)` takes to be read.
MEASURE = """
import importlib, json, sys, time
sys.path.insert(0, ".")
began = time.perf_counter()
import core.access, core.seed
for one in json.load(open("manifest.json"))["features"]:
    importlib.import_module("features." + one["name"])
imported = time.perf_counter()
import app
print(imported - began, time.perf_counter() - imported)
"""


def setting(name: str, default: float) -> float:
    return float(os.environ.get(name, default))


def free_port() -> int:
    with socket.socket() as one:
        one.bind(("127.0.0.1", 0))
        return one.getsockname()[1]


def run(args: list[str], cwd: Path, **more) -> str:
    done = subprocess.run(args, cwd=cwd, capture_output=True, text=True, timeout=900, **more)
    if done.returncode:
        raise RuntimeError(f"{' '.join(args[-3:])}: {done.stdout[-3000:]}{done.stderr[-3000:]}")
    return done.stdout


class Run:
    def __init__(self, folder: Path, minutes: float, features: int, workers: int):
        self.folder, self.app = folder, folder / "app"
        self.seconds, self.features, self.workers = max(20, round(minutes * 60)), features, workers
        self.server = self.client = None
        self.database = pg.Database(f"v2-heavy-db-{os.getpid()}", str(folder / "sock"),
                                    int(setting("PG_MAX", 300)))

    def event(self, kind: str, **facts) -> None:
        line = {"type": kind, "t": time.time(), **facts}
        with open(self.folder / "events.jsonl", "a", encoding="utf-8") as file:
            file.write(json.dumps(line) + "\n")
        print(json.dumps(line)[:300], flush=True)

    def prepare(self) -> int:
        self.app.mkdir()
        (self.folder / "sock").mkdir()
        port = int(setting("PORT", 0)) or free_port()
        made = run([sys.executable, str(HERE / "make.py"), str(self.app),
                    "--features", str(self.features), "--workers", str(self.workers),
                    "--seed", str(int(setting("SEED", 1))), "--port", str(port),
                    "--db-host", str(self.folder / "sock"), "--pool", str(int(setting("POOL", 10)))], HERE)
        print(made, end="")
        self.database.create()
        self.certificate()
        run([*VECTOR, "secrets", "init", "--flavor", "release"], self.app)
        key = subprocess.run(["openssl", "genpkey", "-algorithm", "EC", "-pkeyopt", "ec_paramgen_curve:P-256",
                              "-outform", "DER"], capture_output=True, check=True).stdout
        import base64
        run([*VECTOR, "secrets", "set", "login.key", "--flavor", "release"], self.app,
            input=base64.b64encode(key).decode())
        run([*VECTOR, "migrate", "--flavor", "dev"], self.app)
        self.manifest = json.loads((self.app / "manifest.json").read_text(encoding="utf-8"))
        self.database.sql(pg.seed_sql(self.manifest))
        return port

    def certificate(self) -> None:
        (self.app / "certs").mkdir()
        # A config of our own: the usual one marks the certificate as a CA, which the
        # load client (rustls) refuses for a server.
        config = self.folder / "cert.cnf"
        config.write_text("[req]\ndistinguished_name=name\nx509_extensions=server\nprompt=no\n[name]\n"
                          "CN=localhost\n[server]\nsubjectAltName=DNS:localhost\n"
                          "basicConstraints=critical,CA:FALSE\n")
        run(["openssl", "req", "-x509", "-config", str(config), "-newkey", "ec", "-pkeyopt",
             "ec_paramgen_curve:prime256v1", "-nodes", "-days", "2", "-keyout", "certs/server.key",
             "-out", "certs/server.pem"], self.app)

    def seed_accounts(self) -> None:
        """A first start that makes the accounts. Their password hashes must not be
        in the start time and the memory of the run."""
        self.start_server("seed.log", V2_HEAVY_SEED="1")
        wanted, began = 2 * self.manifest["tenants"], time.monotonic()
        while int(self.database.sql("SELECT count(*) FROM v2_users;")[0][0]) < wanted:
            if time.monotonic() - began > 180:
                raise RuntimeError("the accounts were not made:\n" + (self.folder / "seed.log").read_text()[-4000:])
            time.sleep(0.5)
        self.server.send_signal(signal.SIGTERM)
        self.server.wait(timeout=120)

    def start_server(self, name: str = "server.log", **more: str) -> float:
        env = os.environ | {"VECTOR_KEY_FILE": str(self.app / ".vector/keys/release.key")} | more
        log = self.folder / name
        began = time.monotonic()
        with open(log, "wb") as out:
            self.server = subprocess.Popen([*VECTOR, "run", "--flavor", "release"], cwd=self.app,
                                           env=env, stdout=out, stderr=subprocess.STDOUT)
        while "listening on" not in log.read_text(errors="replace"):
            if self.server.poll() is not None or time.monotonic() - began > 300:
                raise RuntimeError("the server did not start:\n" + log.read_text(errors="replace")[-4000:])
            time.sleep(0.05)
        return time.monotonic() - began

    def load(self, port: int, sampler: Sampler) -> None:
        calm = round(self.seconds * 0.2)
        args = [os.environ["LOAD"], f"127.0.0.1:{port}", "certs/server.pem", "manifest.json",
                str(self.folder / "load.jsonl"), str(self.seconds), str(calm),
                str(setting("RATE", 100)), str(int(setting("CLIENTS", 4)))]
        with open(self.folder / "load.log", "wb") as out:
            self.client = subprocess.Popen(args, cwd=self.app, stdout=out, stderr=subprocess.STDOUT)
        sampler.client = self.client.pid
        lines = self.folder / "load.jsonl"
        began = time.monotonic()
        while not (lines.exists() and '"type":"start"' in lines.read_text(errors="replace").replace(" ", "")):
            if self.client.poll() is not None or time.monotonic() - began > 600:
                raise RuntimeError("the load did not start:\n" + (self.folder / "load.log").read_text()[-4000:])
            time.sleep(0.2)
        sampler.start()
        started = time.monotonic()
        outage = min(setting("OUTAGE", 20), self.seconds / 4)
        self.wait_until(started + self.seconds * 0.5)
        self.event("db_stop")
        stopped = time.monotonic()
        self.database.stop()
        self.event("db_stopped")
        self.wait_until(stopped + outage)
        self.event("db_start")
        self.database.start()
        self.database.wait()
        self.event("db_ready")
        code = self.client.wait(timeout=self.seconds + 600)
        self.event("load_end", code=code)

    def wait_until(self, moment: float) -> None:
        while (left := moment - time.monotonic()) > 0:
            if self.client.poll() is not None:
                raise RuntimeError("the load client ended early:\n" + (self.folder / "load.log").read_text()[-4000:])
            time.sleep(min(left, 0.5))

    def confirmed(self) -> dict[str, list[int]]:
        """The ids of the rows that the server said it had added."""
        for line in report.lines(self.folder / "load.jsonl"):
            if line["type"] == "end":
                return line["added"]
        return {}

    def check(self) -> None:
        """Waits for jobs and events to drain, then looks at the rows."""
        began = time.monotonic()
        while True:
            rows = self.database.sql(pg.check_sql(self.manifest))
            pending = sum(int(n) for check, _, n in rows if check.endswith("_pending"))
            if not pending or time.monotonic() - began > 120:
                break
            time.sleep(2)
        rows += self.database.sql(pg.lost_sql(self.confirmed()))
        self.event("check", drain_seconds=round(time.monotonic() - began, 1),
                   rows=[[check, name, int(n)] for check, name, n in rows],
                   too_many_clients=self.database.too_many_clients())

    def stop_server(self) -> None:
        if self.server is None or self.server.poll() is not None:
            self.event("server_end", code=self.server and self.server.returncode, seconds=0, early=True)
            return
        began = time.monotonic()
        self.server.send_signal(signal.SIGTERM)
        try:
            code = self.server.wait(timeout=60)
        except subprocess.TimeoutExpired:
            code = None
        self.event("server_end", code=code, seconds=round(time.monotonic() - began, 1), early=False)

    def clean(self) -> None:
        for child in (self.client, self.server):
            if child is not None and child.poll() is None:
                child.terminate()
                try:
                    child.wait(timeout=30)
                except subprocess.TimeoutExpired:
                    child.kill()
        with contextlib.suppress(OSError, subprocess.SubprocessError):
            (self.folder / "database.log").write_text(self.database.log(), encoding="utf-8")
        self.database.remove()

    def go(self) -> None:
        port = self.prepare()
        imported, app_read = map(float, run([sys.executable, "-c", MEASURE], self.app).split()[-2:])
        self.seed_accounts()
        ready = self.start_server()
        sampler = Sampler(str(self.folder / "samples.jsonl"), self.server.pid, self.database)
        time.sleep(8)
        sampler.take("before the first request")
        self.event("app", features=self.features, routes=self.manifest["routes"],
                   tables=self.manifest["tables"], workers=self.workers, pool=int(setting("POOL", 10)),
                   max_connections=self.database.most, seconds=self.seconds,
                   import_features_s=round(imported, 3), app_s=round(app_read, 3), ready_s=round(ready, 3))
        try:
            self.load(port, sampler)
        finally:
            sampler.done.set()
            if sampler.is_alive():
                sampler.join(timeout=60)
        self.check()
        self.stop_server()


def main(args: list[str]) -> int:
    if not 1 <= len(args) <= 3:
        print(__doc__, file=sys.stderr)
        return 2
    minutes = float(args[0])
    features = int(args[1]) if len(args) > 1 else 60
    workers = int(args[2]) if len(args) > 2 else 8
    if not os.access(os.environ.get("LOAD", ""), os.X_OK):
        print("drive: LOAD must name the built v2-heavy-load (run.sh builds it)", file=sys.stderr)
        return 2
    work = Path(os.environ.get("V2_HEAVY_WORK") or Path.home() / "vector2/heavy")
    work.mkdir(parents=True, exist_ok=True)
    if not (work / MARKER).exists():
        if any(work.iterdir()):
            print("drive: V2_HEAVY_WORK is not empty and this test did not make it", file=sys.stderr)
            return 2
        (work / MARKER).touch()
    with open(work / "lock", "w") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            print("drive: another heavy run uses this work folder", file=sys.stderr)
            return 2
        folder = work / time.strftime("run-%Y%m%d-%H%M%S")
        folder.mkdir()
        one = Run(folder, minutes, features, workers)
        for stop in (signal.SIGTERM, signal.SIGHUP):
            signal.signal(stop, lambda *_: sys.exit(130))
        failed = ""
        try:
            one.go()
        except (RuntimeError, OSError, subprocess.SubprocessError) as error:
            failed = str(error)
            one.event("broken", error=failed[-3000:])
        finally:
            one.clean()
            # The secrets of the run are not kept beside its results.
            shutil.rmtree(one.app / ".vector", ignore_errors=True)
            shutil.rmtree(folder / "sock", ignore_errors=True)
        text, passed = report.build(folder)
        (folder / "report.md").write_text(text, encoding="utf-8")
        print(text)
        print(f"report: {folder / 'report.md'}")
        return 0 if passed and not failed else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
