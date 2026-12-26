#!/usr/bin/env python3
"""Train the instrumented engine of the Python wheel on checked requests with a database (Linux).

  train_engine_pgo.py --pg-bin DIR --work DIR      LLVM_PROFILE_FILE says where the profile goes

Run it with the Python that has the instrumented wheel. `curl` on PATH must know HTTP/3."""

import argparse
import http.client
import json
import os
import shutil
import ssl
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from bench import HERE, ROWS, BenchError, LocalPostgres, Peer, Server, expected, find_pg_bin, run, vector_toml
from train_server_pgo import exercise

CLIENTS = 8
ROUNDS = 150
WRITER = {"Authorization": "Bearer training-writer"}
READER = {"Authorization": "Bearer training-reader"}
ORDER = {"email": "ana@example.com", "note": "two boxes \u2603", "amounts": [1, 2, 3], "price": 40}


class Client:
    """One kept HTTP/1.1 connection. Every answer is checked."""

    def __init__(self, port: int, cert: Path):
        context = ssl.create_default_context(cafile=cert)
        self.connection = http.client.HTTPSConnection("127.0.0.1", port, timeout=20, context=context)

    def ask(self, method: str, path: str, status: int, headers: dict[str, str] | None = None, body: object = None):
        sent = None if body is None else json.dumps(body)
        extra = {} if body is None else {"Content-Type": "application/json"}
        self.connection.request(method, path, body=sent, headers={**(headers or {}), **extra})
        answer = self.connection.getresponse()
        payload = answer.read()
        if answer.status != status:
            raise BenchError(f"{method} {path}: expected {status}, got {answer.status}: {payload[:300]!r}")
        return answer, json.loads(payload) if payload else None


def one_client(port: int, cert: Path) -> None:
    client = Client(port, cert)
    client.ask("GET", "/bench/page", 200)
    for number in range(ROUNDS):
        item = number % ROWS + 1
        if client.ask("GET", "/bench/hello", 200)[1] != expected("hello"):
            raise BenchError("GET /bench/hello: wrong answer")
        client.ask("GET", "/bench/items", 200)
        answer, _ = client.ask("GET", f"/bench/orders/{item}", 200, READER)
        client.ask("GET", f"/bench/orders/{item}", 304, {**READER, "If-None-Match": answer.getheader("ETag")})
        client.ask("GET", "/bench/orders", 200, READER)
        client.ask("GET", f"/bench/orders?price={number % 1000}", 200, READER)
        client.ask("GET", "/bench/orders/total", 200, READER)
        _, made = client.ask("POST", "/bench/orders", 200, WRITER, ORDER)
        if (made["name"], made["price"]) != (ORDER["note"], 47):
            raise BenchError(f"POST /bench/orders: wrong answer {made!r}")
        client.ask("DELETE", f"/bench/items/{made['id']}", 200)
        client.ask("POST", "/bench/orders", 403, READER, ORDER)
        client.ask("POST", "/bench/orders", 400, WRITER, {**ORDER, "email": "nobody"})
        client.ask("GET", "/bench/orders", 401)
    client.connection.close()


def prepare(work: Path, postgres: LocalPostgres, env: dict[str, str]) -> Path:
    cert, key = work / "cert.pem", work / "key.pem"
    run(["openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes",
         "-days", "2", "-subj", "/CN=localhost", "-addext", "subjectAltName=IP:127.0.0.1",
         "-keyout", str(key), "-out", str(cert)], timeout=20)
    database = argparse.Namespace(db_name="postgres", db_user="postgres", db_host="127.0.0.1", db_port=postgres.port)
    # The app has fixed tokens, which only the dev flavor takes.
    settings = vector_toml(cert, key, database).replace("[flavors.release.database]", "[database]")
    (work / "vector.toml").write_text(settings, encoding="utf-8")
    shutil.copyfile(HERE / "vector2_app.py", work / "bench_app.py")
    shutil.copyfile(HERE / "vector2_engine_app.py", work / "app.py")
    print(run([sys.executable, str(HERE / "vector2_host.py"), "seed", str(ROWS)],
              cwd=work, env=env, timeout=60).strip(), flush=True)
    return cert


def train(work: Path, cert: Path, env: dict[str, str]) -> None:
    command = [sys.executable, str(HERE / "vector2_host.py"), "serve", "{port}"]
    server = Server(Peer("engine", (), (), command, work, env), work, 1)
    try:
        server.wait_ready("/bench/hello")
        for mode in ("--http3-only", "--http1.1"):
            exercise(server.port, cert, mode)
        with ThreadPoolExecutor(max_workers=CLIENTS) as pool:
            for _ in pool.map(lambda _: one_client(server.port, cert), range(CLIENTS)):
                pass
    except Exception:
        print(server.tail(), file=sys.stderr)
        raise
    finally:
        server.stop()
    if server.process.returncode != 0:
        raise BenchError(f"the server ended with {server.process.returncode}, so its profile is not whole")
    print(f"HTTP/1.1: {CLIENTS * ROUNDS} rounds of handlers, login, ETag, SQL and refused requests", flush=True)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--pg-bin", required=True, help="directory containing initdb and postgres")
    parser.add_argument("--work", type=Path, required=True, help="folder for the training app")
    args = parser.parse_args()
    if not Path(os.environ.get("LLVM_PROFILE_FILE", "")).is_absolute():
        parser.error("set LLVM_PROFILE_FILE to an absolute path")
    env = {**os.environ, "VECTOR_FLAVOR": "dev", "PYTHONDONTWRITEBYTECODE": "1"}
    args.work.mkdir(parents=True, exist_ok=True, mode=0o700)
    try:
        with tempfile.TemporaryDirectory(prefix="training-", dir=args.work.resolve()) as folder:
            postgres = LocalPostgres(find_pg_bin(args.pg_bin).resolve())
            try:
                train(Path(folder), prepare(Path(folder), postgres, env), env)
            finally:
                postgres.remove()
    except (BenchError, OSError, http.client.HTTPException) as error:
        print(f"PGO training failed: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
