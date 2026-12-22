"""Tenant-scoped retrieval over PostgreSQL pgvector."""

import math
from collections.abc import Sequence
from dataclasses import dataclass
from importlib.resources import files
from typing import Protocol

from vector2.core.errors import Forbidden, Invalid
from vector2.data import batch
from vector2.data.db import Db


TEXT_BYTES = 1024 * 1024
MAX_CHUNKS = 128
CHUNK_BYTES = 16 * 1024
MAX_DIMENSIONS = 2000
MAX_TOP_K = 100
_MAX_ID_BYTES = 128
_MAX_VECTOR_COMPONENT = 1e18


class Embedder(Protocol):
    """Applications can inject either a configured embedder or a fake."""

    async def embed(self, texts: Sequence[str]) -> Sequence[Sequence[float]]: ...


@dataclass(frozen=True, slots=True)
class Passage:
    """One stored chunk with its zero-based index and cosine distance."""

    document: str
    index: int
    text: str
    distance: float


def schema_sql() -> str:
    """Return the versioned PostgreSQL migration for offline review."""
    return files("vector2").joinpath("rag_schema.sql").read_text(encoding="utf-8")


def _tenant() -> str:
    request = batch.request()
    if request is None or request.public or request.caller is None or not request.caller.tenant:
        raise Forbidden("RAG needs an authenticated tenant.")
    return request.caller.tenant


def _text(value, maximum) -> int:
    if type(value) is not str or not value or len(value) > maximum or "\0" in value:
        raise Invalid("Supply nonempty text within the RAG byte limit.")
    try:
        size = len(value.encode("utf-8"))
    except UnicodeEncodeError:
        raise Invalid("Supply valid UTF-8 text.") from None
    if size > maximum:
        raise Invalid("Supply nonempty text within the RAG byte limit.")
    return size


class Rag:
    """Search and replace passages for the authenticated caller's tenant."""

    def __init__(self, db: Db, embedder: Embedder, *, dimensions: int):
        if type(dimensions) is not int or not 1 <= dimensions <= MAX_DIMENSIONS:
            raise ValueError("Set RAG dimensions from 1 to 2000.")
        self._db = db
        self._embedder = embedder
        self._dimensions = dimensions

    async def _vectors(self, texts):
        output = await self._embedder.embed(texts)
        if not isinstance(output, Sequence) or len(output) != len(texts):
            raise Invalid("The embedder returned the wrong number of vectors.")
        result = []
        for values in output:
            if not isinstance(values, Sequence) or len(values) != self._dimensions:
                raise Invalid("The embedder returned a vector with the wrong dimensions.")
            if any(type(value) not in (int, float) or not -_MAX_VECTOR_COMPONENT <= value <= _MAX_VECTOR_COMPONENT
                   or not math.isfinite(value) for value in values):
                raise Invalid("The embedder returned an invalid vector coordinate.")
            norm = math.hypot(*values)
            if norm == 0:
                raise Invalid("The embedder returned a zero-magnitude vector.")
            # Unit vectors keep pgvector's float32 norm arithmetic in range.
            result.append("[" + ",".join(format(n / norm, ".9g") for n in values) + "]")
        return result

    async def _set_tenant(self, tenant: str) -> None:
        await self._db._run("SELECT pg_catalog.set_config('vector2_rag.tenant', $1, true)", [tenant])

    async def put(self, document: str, chunks: Sequence[str]) -> None:
        """Replace a tenant's document and its chunks in one transaction."""
        tenant = _tenant()
        _text(document, _MAX_ID_BYTES)
        if type(chunks) not in (list, tuple) or not 1 <= len(chunks) <= MAX_CHUNKS:
            raise Invalid("Supply from 1 to 128 text chunks.")
        chunks = tuple(chunks)
        if sum(_text(chunk, CHUNK_BYTES) for chunk in chunks) > TEXT_BYTES:
            raise Invalid("Keep a RAG document within 1 MiB.")
        vectors = await self._vectors(chunks)
        async with self._db.transaction():
            await self._set_tenant(tenant)
            await self._db._run(
                "INSERT INTO vector2_rag.documents (tenant, document, dimensions) VALUES ($1, $2, $3) "
                "ON CONFLICT (tenant, document) DO UPDATE SET dimensions = EXCLUDED.dimensions",
                [tenant, document, self._dimensions],
            )
            await self._db._run(
                "DELETE FROM vector2_rag.chunks WHERE tenant = $1 AND document = $2",
                [tenant, document],
            )
            await self._db._run(
                "INSERT INTO vector2_rag.chunks (tenant, document, position, content, embedding) "
                "SELECT $1, $2, parts.n, parts.content, parts.embedding::public.vector "
                "FROM unnest($3::text[], $4::text[]) WITH ORDINALITY AS parts(content, embedding, n)",
                [tenant, document, list(chunks), vectors],
            )
            self._db._changed("vector2_rag.chunks")

    async def search(self, text: str, *, top_k: int = 5) -> list[Passage]:
        """Return the closest matching passages in the authenticated tenant."""
        tenant = _tenant()
        _text(text, CHUNK_BYTES)
        if type(top_k) is not int or not 1 <= top_k <= MAX_TOP_K:
            raise Invalid("Set RAG top_k from 1 to 100.")
        vector, = await self._vectors((text,))
        async with self._db.transaction():
            await self._set_tenant(tenant)
            rows, _ = await self._db._run(
                "SELECT document, position, content, "
                "embedding OPERATOR(public.<=>) $2::text::public.vector AS distance "
                "FROM vector2_rag.chunks "
                "WHERE tenant = $1 AND public.vector_dims(embedding) = $3::int8 "
                "ORDER BY distance, document, position LIMIT $4",
                [tenant, vector, self._dimensions, top_k],
            )
        return [Passage(row["document"], row["position"] - 1, row["content"], row["distance"])
                for row in rows]
