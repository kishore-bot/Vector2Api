"""Two apps talk through a real Kafka, only from the wheels in `V2_WHEELS`. Runs on
Linux and on Windows. `V2_KAFKA` is the address of a server that makes topics by
itself, such as `localhost:9092`; without it nothing runs."""

import json
import os
import secrets
import time

import pytest
from test_new_user import BIN, END, Server, place, run, vector2  # noqa: F401

KAFKA = os.environ.get("V2_KAFKA")
pytestmark = pytest.mark.skipif(not KAFKA or not os.environ.get("V2_WHEELS"), reason="V2_KAFKA or V2_WHEELS is not set")

TOML = """
[app]
name = "{name}"
[server]
http_tcp = true
log = "json"
[modules]
use = ["db", "sqlite", "events", "kafka"]
[db]
kind = "sqlite"
name = "{name}.db"
[kafka]
servers = ["{kafka}"]
tls = false
{lines}
"""

EVENT = '''
from dataclasses import dataclass

from vector2 import App, Caller, Send, command, event, query, unit
from vector2.db import Model, add, db, find, key
from vector2.events import listen


@event(durable=True, key="order")
@dataclass
class Paid:
    order: int
    note: str
'''

SENDER = EVENT + '''

@unit
class Till:
    paid: Send[Paid]

    @command(allow="pay")
    async def pay(self, order: int) -> None:
        await self.paid(Paid(order, "grüße " * 50))


app = App(Till, tokens={"ann-dev": Caller("acme", "ann", ("pay",))})
'''

TAKER = EVENT + '''

class Seen(Model, table="seen"):
    id: int = key()
    number: int
    note: str


@unit
class Books:
    @db
    def keep(self, number: int, note: str) -> None:
        add(Seen(number=number, note=note))

    @db
    def rows(self) -> list[Seen]:
        return find(Seen, order=Seen.id, limit=100)

    @listen
    async def book(self, paid: Paid) -> None:
        await self.keep(paid.order, paid.note)

    @query(public=True)
    async def seen(self) -> list[Seen]:
        return await self.rows()


app = App(Books)
'''


def made(place, vector2, name, app, lines, secret):
    folder = place / name
    folder.mkdir()
    (folder / "vector.toml").write_text(TOML.format(name=name, kafka=KAFKA, lines=lines), "utf-8")
    (folder / "app.py").write_text(app, "utf-8")
    run(vector2, "install", "sqlite", "events", "kafka", "--from", place / "wheels", cwd=folder)
    run(vector2, "secrets", "init", "--flavor", "dev", cwd=folder)
    run(vector2, "secrets", "set", "kafka.secret", "--flavor", "dev", cwd=folder, input=secret)
    run(vector2, "check", cwd=folder)
    return folder


def test_an_event_goes_through_kafka_once(place, vector2):  # noqa: F811
    topic, secret = f"paid-{secrets.token_hex(4)}", secrets.token_urlsafe(48)
    till = made(place, vector2, "till", SENDER, f'send = "{topic}"\n[events]\nforward = ["kafka/out"]\nsource = "till"', secret)
    books = made(place, vector2, "books", TAKER, f'receive = ["{topic}"]\naccept = ["Paid"]\ntenants = ["till=acme"]', secret)
    sender = Server(vector2, 18481, "dev", cwd=till)
    try:
        for order in range(20):
            status, body = sender.get(f"/till/pay?order={order}", "-X", "POST", "-H", "authorization: Bearer ann-dev")
            assert status == 200, (status, body, sender.text()[-3000:])
        taker = Server(vector2, 18482, "dev", cwd=books)
        try:
            taker.until(lambda: len(json.loads(taker.get("/books/seen")[1])) >= 20, f"not all came\n{sender.text()[-2000:]}")
            time.sleep(2)
            rows = json.loads(taker.get("/books/seen")[1])
            assert sorted(row["number"] for row in rows) == list(range(20))
            assert {row["note"] for row in rows} == {"grüße " * 50}
        finally:
            assert taker.end() == 0, taker.text()[-2000:]
    finally:
        assert sender.end() == 0, sender.text()[-2000:]
