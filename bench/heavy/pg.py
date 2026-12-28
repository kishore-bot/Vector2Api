"""The PostgreSQL of one run, in a container of its own name, and the SQL of the test:
the seeded rows before it and the checks of the data after it.

The container has no network and no port: the app reaches it by its socket.
"""

import os
import subprocess
import time

IMAGE = os.environ.get("PG_IMAGE", "docker.io/library/postgres:18.7-trixie")
SEEDED = 120
EXTRA_VALUES = {"note": "''", "priority": "0", "score": "0", "flagged": "false"}


def podman(*args: str, check: bool = True, timeout: float = 120) -> str:
    done = subprocess.run(["podman", *args], capture_output=True, text=True, timeout=timeout)
    if check and done.returncode:
        raise RuntimeError(f"podman {args[0]}: {done.stderr.strip()}")
    return done.stdout


class Database:
    def __init__(self, name: str, sock: str, max_connections: int):
        if not name.startswith("v2-heavy-"):
            raise ValueError("the container of this test is named v2-heavy-*")
        self.name, self.sock, self.most = name, sock, max_connections

    def create(self) -> None:
        os.chmod(self.sock, 0o777)
        podman("run", "-d", "--name", self.name, "--pull", "never", "--network", "none",
               "-v", f"{self.sock}:/var/run/postgresql", "-e", "POSTGRES_USER=vector",
               "-e", "POSTGRES_DB=vector", "-e", "POSTGRES_HOST_AUTH_METHOD=trust",
               IMAGE, "-c", f"max_connections={self.most}",
               *(part for one in os.environ.get("PG_ARGS", "").split() for part in ("-c", one)))
        self.wait()

    def wait(self) -> None:
        for _ in range(600):
            # TCP answers only when the set-up of the database is over.
            done = subprocess.run(
                ["podman", "exec", self.name, "pg_isready", "-q", "-h", "127.0.0.1", "-U", "vector"],
                capture_output=True, timeout=30)
            if done.returncode == 0:
                return
            time.sleep(0.2)
        raise RuntimeError("PostgreSQL did not become ready")

    def stop(self) -> None:
        podman("stop", "-t", "5", self.name)

    def start(self) -> None:
        podman("start", self.name)

    def remove(self) -> None:
        # Only the container of this run, with its own volume.
        podman("rm", "-f", "-v", "-t", "5", self.name, check=False)

    def sql(self, text: str) -> list[list[str]]:
        out = subprocess.run(
            ["podman", "exec", "-i", self.name, "psql", "-U", "vector", "-d", "vector",
             "-qAtX", "-v", "ON_ERROR_STOP=1", "-F", "\t"],
            input=text, capture_output=True, text=True, timeout=300)
        if out.returncode:
            raise RuntimeError(f"psql: {out.stderr.strip()}")
        return [line.split("\t") for line in out.stdout.splitlines() if line]

    def log(self) -> str:
        done = subprocess.run(["podman", "logs", self.name], capture_output=True, text=True, errors="replace",
                              timeout=120)
        return done.stdout + done.stderr

    def too_many_clients(self) -> int:
        return self.log().count("too many clients")


def seed_sql(manifest: dict) -> str:
    """The rows of every tenant. The load client checks them with the same rule."""
    tenants = manifest["tenants"] - 1
    title = "'t'||t||'/s'||n"
    amount = "(t*1000003+n*7919)%100000"
    rows = f"FROM generate_series(0,{tenants}) t, generate_series(1,{SEEDED}) n ORDER BY t, n"
    out = []
    for one in manifest["features"]:
        name = one["name"]
        if one["kind"] == "plain":
            columns = ["tenant_id", "title", "amount", "bucket", "job_done", "event_done", "created"]
            values = ["'t'||t", title, amount, "'t'||t||'/b'||(n%5)", "true", "true", "now()"]
            columns += one["extras"]
            values += [EXTRA_VALUES[extra] for extra in one["extras"]]
            out.append(f'INSERT INTO "{name}" ({", ".join(columns)}) SELECT {", ".join(values)} {rows};')
        elif one["kind"] == "relation":
            out.append(f'INSERT INTO "{name}" (tenant_id, title, amount, created) '
                       f"SELECT 't'||t, {title}, {amount}, now() {rows};")
            out.append(f'INSERT INTO "{name}_lines" (tenant_id, parent_id, label, qty) '
                       f"SELECT tenant_id, id, title||'/L'||k, k FROM \"{name}\", generate_series(0,2) k;")
    out.append("ANALYZE;")
    return "\n".join(out)


def lost_sql(added: dict[str, list[int]]) -> str:
    """One line for each feature: the confirmed ids that have no row."""
    parts = []
    for name, ids in added.items():
        if ids:
            listed = ",".join(str(int(one)) for one in ids)
            parts.append(f"SELECT 'lost', '{name}', count(*) FROM unnest('{{{listed}}}'::bigint[]) AS a(id) "
                         f'WHERE NOT EXISTS (SELECT 1 FROM "{name}" r WHERE r.id = a.id)')
    return " UNION ALL ".join(parts) + ";" if parts else ""


def check_sql(manifest: dict) -> str:
    """One line for each thing to look at: (check, feature, count)."""
    written = "title LIKE '%/w%'"
    parts = []

    def count(check: str, name: str, table: str, where: str) -> None:
        parts.append(f"SELECT '{check}', '{name}', count(*) FROM {table} WHERE {where}")

    for one in manifest["features"]:
        name = one["name"]
        if one["kind"] == "tool":
            continue
        count("written", name, f'"{name}"', written)
        count("leaks", name, f'"{name}"', "split_part(title,'/',1) <> tenant_id")
        if one["job"]:
            count("job_pending", name, f'"{name}"', f"{written} AND NOT job_done")
        if one["event"]:
            count("event_pending", name, f'"{name}"', f"{written} AND NOT event_done")
        if one["kind"] == "relation":
            count("leaks", name, f'"{name}_lines"', "split_part(label,'/',1) <> tenant_id")
            count("half_written", name, f'"{name}" p', f'{written} AND (SELECT count(*) FROM '
                  f'"{name}_lines" l WHERE l.parent_id = p.id) < 2')
    return " UNION ALL ".join(parts) + ";"
