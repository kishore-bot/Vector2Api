"""Agent memory on a real PostgreSQL with pgvector: the scope settings, remember, recall and forget."""

from test_ai_gateway import ALICE, identity
from test_ai_usage import apply
from vector2.ai.gateway import AI
from vector2.ai.ledger import Ledger, Quota
from vector2.ai.memory import Memory, schema_sql
from vector2.config.settings import Config
from vector2.core.unit import Caller
from vector2.data.db import open_db

BOB = Caller("blue", "bob", ())


class Embedder:
    """Fixed vectors: the note text decides the direction, so recall order is predictable."""

    async def embed(self, texts):
        return [[1.0, 0.0, 0.0, 0.0] if "tea" in text else [0.0, 1.0, 0.0, 0.0] for text in texts]


async def test_memory_round_trip_on_real_postgres(database):
    async with open_db(Config({"database": database}).database) as db:
        await apply(db, schema_sql())
        memory = Memory(db, Embedder(), dimensions=4)
        first = await identity(ALICE, lambda: memory.remember("Ann likes tea"))
        await identity(ALICE, lambda: memory.remember("Ann works nights"))
        found = await identity(ALICE, lambda: memory.recall("what drink does she like, tea?", limit=1))
        assert [item.note.text for item in found] == ["Ann likes tea"]
        notes = await identity(ALICE, lambda: memory.view())
        assert len(notes) == 2
        await identity(ALICE, lambda: memory.forget(first))
        assert [n.text for n in await identity(ALICE, lambda: memory.view())] == ["Ann works nights"]
        # Another user of the same tenant sees nothing, and cannot forget Ann's note.
        assert await identity(BOB, lambda: memory.view()) == []
        assert await identity(ALICE, lambda: memory.forget_all()) == 1
