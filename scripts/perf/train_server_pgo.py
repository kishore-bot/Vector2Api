#!/usr/bin/env python3
"""Train an instrumented vector2-server on verified loopback requests (Linux)."""

import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from bench import HERE, ROWS, BenchError, LocalPostgres, expected, find_pg_bin, run, vector_toml

CLIENTS = 4
ROUNDS = 32
READS_PER_ROUND = 16
PAGE = "/bench/page"
ITEMS = "/bench/items"
MISSING = {"error": {"code": "E_NOT_FOUND", "message": "there is no such Item"}}
PROTOCOLS = {"--http3-only": "3", "--http1.1": "1.1"}
SEPARATOR = "\x1e"  # Unescaped control characters cannot appear inside JSON.


def server_port(process, log_path: Path) -> int:
    deadline = time.monotonic() + 60
    while time.monotonic() < deadline and process.poll() is None:
        for line in log_path.read_text(errors="replace").splitlines(keepends=True):
            if line.startswith("ready ") and line.endswith("\n"):
                return int(line.split()[1])
        time.sleep(0.05)
    raise BenchError("vector2-server did not become ready")


def fetch(
    curl: list[str], protocol: str, *urls: str, method: str = "GET",
    status: int = 200, body: dict | None = None,
) -> list:
    options = ["--request", method]
    if body is not None:
        options += ["--header", "Content-Type: application/json", "--data-binary", json.dumps(body)]
    output = run([*curl, *options, *urls], timeout=len(urls) * 10 + 5)
    parts = output.split(SEPARATOR)
    if len(parts) != len(urls) * 2 + 1 or parts[-1]:
        raise BenchError(f"{method} {urls[0]}: expected {len(urls)} curl responses")
    answers = []
    for url, payload, result in zip(urls, parts[::2], parts[1::2]):
        if result != f"{protocol} {status}":
            raise BenchError(f"{method} {url}: expected HTTP/{protocol} status {status}, got {result}: {payload[:300]}")
        try:
            answers.append(json.loads(payload))
        except json.JSONDecodeError as error:
            raise BenchError(f"{method} {url}: invalid JSON: {payload[:300]}") from error
    return answers


def check(found: object, wanted: object, operation: str) -> None:
    if found != wanted:
        raise BenchError(f"{operation}: expected {wanted!r}, got {found!r}")


def exercise(port: int, cert: Path, mode: str) -> None:
    protocol = PROTOCOLS[mode]
    curl = [
        "curl", "--disable", "--noproxy", "*", mode, "--cacert", str(cert),
        "--silent", "--show-error", "--fail-early", "--max-time", "10",
        "--write-out", f"{SEPARATOR}%{{http_version}} %{{http_code}}{SEPARATOR}",
    ]
    base = f"https://127.0.0.1:{port}"
    page = expected("page")

    def reads(client: int) -> None:
        for round_number in range(ROUNDS):
            for answer in fetch(curl, protocol, *([base + PAGE] * READS_PER_ROUND)):
                check(answer, page, "GET " + PAGE)
            start = (client * ROUNDS + round_number) * READS_PER_ROUND
            ids = [i % ROWS + 1 for i in range(start, start + READS_PER_ROUND)]
            urls = [f"{base}{ITEMS}/{item_id}" for item_id in ids]
            for item_id, answer in zip(ids, fetch(curl, protocol, *urls)):
                check(answer, {"id": item_id, "name": f"item {item_id}", "price": item_id * 7 % 1000},
                      f"GET seeded item {item_id}")

    def rows(client: int) -> None:
        for round_number in range(ROUNDS):
            data = {"name": f"training {client} {round_number}", "price": round_number}
            made, = fetch(curl, protocol, base + ITEMS, method="POST", body=data)
            item_id = made.get("id") if isinstance(made, dict) else None
            if type(item_id) is not int or item_id <= ROWS:
                raise BenchError(f"POST {ITEMS}: expected a new row, got {made!r}")
            check(made, {"id": item_id, **data}, "POST " + ITEMS)
            path = f"{base}{ITEMS}/{item_id}"
            found, = fetch(curl, protocol, path)
            check(found, made, f"GET item {item_id}")
            change = {"price": round_number + 1000}
            updated, = fetch(curl, protocol, path, method="PATCH", body=change)
            check(updated, made | change, f"PATCH item {item_id}")
            deleted, = fetch(curl, protocol, path, method="DELETE")
            check(deleted, None, f"DELETE item {item_id}")
            missing, = fetch(curl, protocol, path, status=404)
            check(missing, MISSING, f"GET deleted item {item_id}")

    with ThreadPoolExecutor(max_workers=CLIENTS) as pool:
        # Finish reading the seed rows before the writes can affect the newest page.
        for _ in pool.map(reads, range(CLIENTS)):
            pass
        for _ in pool.map(rows, range(CLIENTS)):
            pass
    reads_per_kind = CLIENTS * ROUNDS * READS_PER_ROUND
    print(f"HTTP/{protocol}: verified {reads_per_kind} pages, {reads_per_kind} point reads "
          f"and {CLIENTS * ROUNDS} CRUD cycles", flush=True)


def train(server: Path, work: Path, cert: Path, env: dict[str, str]) -> None:
    log_path = work / "server.log"
    with log_path.open("wb") as log:
        process = subprocess.Popen(
            [str(server), ".vector/native/app.manifest", "--port", "0"],
            cwd=work, env={**env, "LLVM_PROFILE_FILE": os.environ["LLVM_PROFILE_FILE"]},
            stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT,
        )
    try:
        try:
            port = server_port(process, log_path)
            for mode in PROTOCOLS:
                exercise(port, cert, mode)
            if process.poll() is not None:
                raise BenchError(f"vector2-server stopped before SIGTERM (exit {process.returncode})")
        finally:
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=20)
                except subprocess.TimeoutExpired as error:
                    process.kill()
                    process.wait()
                    raise BenchError("vector2-server did not drain after SIGTERM") from error
        if process.returncode != 0:
            raise BenchError(f"vector2-server exited with {process.returncode} after SIGTERM")
    except Exception:
        print(log_path.read_text(errors="replace")[-4000:], file=sys.stderr, end="")
        raise
    print("vector2-server drained and exited 0 after SIGTERM", flush=True)


def prepare(work: Path, pg: LocalPostgres, env: dict[str, str]) -> Path:
    cert, key = work / "cert.pem", work / "key.pem"
    run(["openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes",
         "-days", "2", "-subj", "/CN=localhost", "-addext", "subjectAltName=IP:127.0.0.1",
         "-keyout", str(key), "-out", str(cert)], timeout=20)
    db = argparse.Namespace(db_name="postgres", db_user="postgres", db_host="127.0.0.1", db_port=pg.port)
    (work / "vector.toml").write_text(vector_toml(cert, key, db), encoding="utf-8")
    shutil.copyfile(HERE / "vector2_native_app.py", work / "vector2_native_app.py")
    shutil.copyfile(HERE / "vector2_pgo_app.py", work / "app.py")
    print(run([sys.executable, str(HERE / "vector2_host.py"), "seed", str(ROWS)],
              cwd=work, env=env, timeout=60).strip(), flush=True)
    vector = Path(sys.executable).parent / "vector"
    print(run([str(vector), "build", "--native", "app.py", "--flavor", "release"],
              cwd=work, env=env, timeout=60).strip(), flush=True)
    return cert


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", type=Path, required=True, help="instrumented vector2-server binary")
    parser.add_argument("--pg-bin", required=True, help="directory containing initdb and postgres")
    parser.add_argument("--work", type=Path, required=True, help="scratch directory for the training app")
    args = parser.parse_args()
    if not Path(os.environ.get("LLVM_PROFILE_FILE", "")).is_absolute():
        parser.error("set LLVM_PROFILE_FILE to an absolute profile output path")
    if not args.server.is_file():
        parser.error(f"server binary does not exist at {args.server}")
    env = {**os.environ, "VECTOR_FLAVOR": "release", "PYTHONDONTWRITEBYTECODE": "1"}
    del env["LLVM_PROFILE_FILE"]
    try:
        curl_version = run(["curl", "--disable", "--version"], timeout=10)
        if not any("HTTP3" in line.split() for line in curl_version.splitlines() if line.startswith("Features:")):
            raise BenchError("curl from PATH must support HTTP/3")
        args.work.mkdir(parents=True, exist_ok=True, mode=0o700)
        with tempfile.TemporaryDirectory(prefix="training-", dir=args.work.resolve()) as folder:
            work = Path(folder)
            postgres = LocalPostgres(find_pg_bin(args.pg_bin).resolve())
            try:
                cert = prepare(work, postgres, env)
                train(args.server.resolve(), work, cert, env)
            finally:
                postgres.remove()
    except (BenchError, OSError, subprocess.TimeoutExpired) as error:
        print(f"PGO training failed: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
