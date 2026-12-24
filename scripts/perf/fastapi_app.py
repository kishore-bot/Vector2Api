"""The FastAPI peer: the same two routes and answers as vector2_app.py.

Served by Uvicorn (uvloop, httptools, one worker, TLS, HTTP/1.1). The database comes
from PERF_DB_DSN, a postgresql:// URL. The pool has as many connections as [database]
pool of the Vector2API peers (30).
"""

import base64
import os
from contextlib import asynccontextmanager

import asyncpg
from fastapi import FastAPI

SIZE = 20
POOL = 30
SELECT = "SELECT id, name, price FROM items ORDER BY id DESC LIMIT $1"


def cursor(id: int) -> str:
    return base64.urlsafe_b64encode(f"{len(str(id))}:{id}".encode()).decode().rstrip("=")


@asynccontextmanager
async def lifespan(app: FastAPI):
    app.state.pool = await asyncpg.create_pool(os.environ["PERF_DB_DSN"], min_size=1, max_size=POOL)
    try:
        yield
    finally:
        await app.state.pool.close()


app = FastAPI(lifespan=lifespan, docs_url=None, redoc_url=None, openapi_url=None)


@app.get("/bench/hello")
async def hello() -> dict:
    return {"message": "Hello, World!"}


@app.get("/bench/items")
async def items() -> dict:
    rows = await app.state.pool.fetch(SELECT, SIZE + 1)
    shown = [{"id": r["id"], "name": r["name"], "price": r["price"]} for r in rows[:SIZE]]
    return {"rows": shown, "next_cursor": cursor(shown[-1]["id"]) if len(rows) > SIZE else None}
