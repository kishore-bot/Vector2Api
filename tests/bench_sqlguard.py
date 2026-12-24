"""Run on each revision with python -m pytest -qs tests/bench_sqlguard.py."""

from statistics import median, quantiles
from time import perf_counter_ns

import pytest

from vector2 import Model, _native, key
from vector2.config.settings import Config
from vector2.data.db import open_db

WARMUP = 100
SAMPLES = 1_000


class BenchNote(Model, table="sqlguard_bench"):
    id: int = key()
    body: str


def report(label, times):
    p95 = quantiles(times, n=100, method="inclusive")[94]
    print(
        f"{label}, {WARMUP} warmups, {len(times)} sequential samples, "
        f"median {median(times) / 1_000:.3f} us, p95 {p95 / 1_000:.3f} us"
    )


@pytest.mark.parametrize("form", ["unqualified", "qualified", "model"])
async def test_handwritten_sql_latency(database, form):
    times = []
    row_id = 42
    if form == "model":
        statement = t"SELECT {BenchNote.body} FROM {BenchNote} WHERE {BenchNote.id} = {row_id}"
        sql = 'SELECT "sqlguard_bench"."body" FROM "sqlguard_bench" WHERE "sqlguard_bench"."id" = $1'
    elif form == "qualified":
        statement = t"SELECT b.body FROM sqlguard_bench b WHERE b.id = {row_id}"
        sql = "SELECT b.body FROM sqlguard_bench b WHERE b.id = $1"
    else:
        statement = t"SELECT body FROM sqlguard_bench WHERE id = {row_id}"
        sql = "SELECT body FROM sqlguard_bench WHERE id = $1"
    async with open_db(Config({"database": database}).database) as db:
        await db._run("CREATE TABLE sqlguard_bench (id integer PRIMARY KEY, body text)", [])
        await db.sql(t"INSERT INTO sqlguard_bench (id, body) VALUES ({row_id}, {'fixture'})")
        for trial in range(WARMUP + SAMPLES):
            start = perf_counter_ns()
            rows = await db._dicts(statement)
            elapsed = perf_counter_ns() - start
            assert rows == [{"body": "fixture"}]
            if trial >= WARMUP:
                times.append(elapsed)
    report(f"db.sql ({form}) on local PostgreSQL", times)

    guard_sql = getattr(_native, "guard_sql", None)
    if guard_sql is None:
        return
    times = []
    for trial in range(WARMUP + SAMPLES):
        start = perf_counter_ns()
        result = guard_sql(sql, False, False)
        elapsed = perf_counter_ns() - start
        assert result is None
        if trial >= WARMUP:
            times.append(elapsed)
    report(f"native guard ({form})", times)
