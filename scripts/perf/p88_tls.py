#!/usr/bin/env python3
"""Compare fresh TLS 1.3 timings with one certificate and the same curl client."""

import argparse
import contextlib
import json
import random
import socket
import subprocess
import time
from pathlib import Path
from tempfile import TemporaryDirectory

from p88_network import curl_base, server


@contextlib.contextmanager
def openssl_server(folder, cpus):
    with socket.socket() as reserved:
        reserved.bind(("127.0.0.1", 0))
        port = reserved.getsockname()[1]
    certificate = folder / ".vector" / "cert.pem"
    key = folder / ".vector" / "key.pem"
    command = [
        "openssl", "s_server", "-quiet", "-tls1_3", "-alpn", "http/1.1",
        "-accept", f"127.0.0.1:{port}", "-cert", str(certificate),
        "-key", str(key), "-www",
    ]
    if cpus:
        command = ["taskset", "-c", cpus, *command]
    with subprocess.Popen(command, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL) as child:
        try:
            deadline = time.monotonic() + 5
            while True:
                if child.poll() is not None or time.monotonic() >= deadline:
                    raise RuntimeError("The local OpenSSL reference failed to start")
                try:
                    with socket.create_connection(("127.0.0.1", port), timeout=0.1):
                        break
                except OSError:
                    time.sleep(0.02)
            yield port
        finally:
            if child.poll() is None:
                child.terminate()
                child.wait(timeout=5)


def timings(name, folder, port, protocol, path, cpus, round_number):
    command = curl_base(protocol, folder, port, cpus)
    answer = subprocess.check_output([
        *command, "--tls13-ciphers", "TLS_AES_128_GCM_SHA256", "--curves", "X25519",
        "--output", "/dev/null",
        "--write-out", "%{response_code} %{http_version} %{num_connects} "
        "%{time_connect} %{time_appconnect} %{time_starttransfer} %{time_total}",
        f"https://localhost:{port}{path}",
    ], text=True, timeout=15)
    status, version, count, connect, tls, first, total = answer.split()
    # OpenSSL's built-in page can use an HTTP/1.0 response even when the
    # client requests HTTP/1.1 and the server advertises that ALPN.
    versions = ("1", "1.0", "1.1") if name == "openssl-h1" else ({"h1": "1.1", "h2": "2"}[protocol],)
    if status != "200" or version not in versions or count != "1":
        raise RuntimeError(f"Unexpected cold connection result: {status} {version} {count}")
    connect, tls, first, total = map(float, (connect, tls, first, total))
    return {
        "target": name, "round": round_number,
        "connect_ms": 1000 * connect, "tls_ms": 1000 * (tls - connect),
        "after_tls_to_first_byte_ms": 1000 * (first - tls), "total_ms": 1000 * total,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--rounds", type=int, default=30)
    parser.add_argument("--server-cpus")
    parser.add_argument("--client-cpu")
    args = parser.parse_args()
    if not 1 <= args.rounds <= 100:
        parser.error("choose 1 to 100 rounds")
    with TemporaryDirectory(prefix="p88-tls-", dir=args.output.resolve().parent) as work, \
         args.output.open("x", encoding="utf-8", newline="\n") as evidence:
        folder = Path(work)
        with server(folder, args.server_cpus) as (_, vector), \
             openssl_server(folder, args.server_cpus) as reference:
            targets = [
                ("vector-h1", vector, "h1", "/bench/json"),
                ("vector-h2", vector, "h2", "/bench/json"),
                ("openssl-h1", reference, "h1", "/"),
            ]
            rng = random.Random(88)
            for round_number in range(args.rounds + 1):
                rng.shuffle(targets)
                for name, port, protocol, path in targets:
                    row = timings(name, folder, port, protocol, path, args.client_cpu, round_number)
                    if round_number:
                        print(json.dumps(row), file=evidence, flush=True)


if __name__ == "__main__":
    main()
