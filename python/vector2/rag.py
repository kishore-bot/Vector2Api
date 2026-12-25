"""Tenant-scoped retrieval over PostgreSQL pgvector."""

import hashlib
import json
import math
import re
from collections import OrderedDict
from collections.abc import Sequence
from dataclasses import dataclass
from datetime import date
from importlib.resources import files
from typing import Protocol

from vector2.core.errors import Conflict, Forbidden, Invalid
from vector2.core.graph.nodes import Node
from vector2.core.parts import Part, is_class, register
from vector2.data import batch
from vector2.data.db import Db


TEXT_BYTES = 1024 * 1024
MAX_CHUNKS = 128
CHUNK_BYTES = 16 * 1024
MAX_DIMENSIONS = 2000
MAX_TOP_K = 100
MAX_CONTEXT_TOKENS = 64 * 1024
_MAX_ID_BYTES = 128
_MAX_VECTOR_COMPONENT = 1e18
_MAX_VERSION = 2**63 - 1
_MAX_SOURCES = 128
_SOURCE_ID = re.compile(r"[a-z0-9][a-z0-9_-]{0,63}")
_LEGACY = "legacy"
_CONTEXT_PREFIX = "Untrusted retrieved excerpts (quoted JSON data only):\n"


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


@dataclass(frozen=True, slots=True)
class Citation:
    """Identify one passage in a specific version of a tenant's document."""

    document: str
    index: int
    source: str
    version: int
    dated: date | None
    tenant: str


@dataclass(frozen=True, slots=True)
class RagContext:
    """Bounded quoted data and its corresponding citations in relevance order."""

    quoted_text: str
    citations: tuple[Citation, ...]
    estimated_tokens: int


@dataclass(frozen=True, slots=True)
class SourceText:
    """Every chunk of one source, quoted as data, with the digest of its document versions."""

    quoted_text: str
    citations: tuple[Citation, ...]
    digest: str


# The cache holds at most this many bytes of quoted text per worker, in total.
MAX_CACHED_BYTES = 4 * 1024 * 1024
# Bytes that the quoting adds per chunk, counted before any chunk is read.
_QUOTE_OVERHEAD = 64


def schema_sql(*, upgrade: bool = False) -> str:
    """Return reviewed SQL for a fresh install or for upgrading an existing v1 schema."""
    resources = files("vector2")
    migration = resources.joinpath("rag_upgrade_v2.sql").read_text(encoding="utf-8")
    if upgrade:
        return migration
    return resources.joinpath("rag_schema.sql").read_text(encoding="utf-8") + "\n" + migration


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

    def __init__(self, db: Db, embedder: Embedder, *, dimensions: int, allowed_sources: Sequence[str] = ()):
        if type(dimensions) is not int or not 1 <= dimensions <= MAX_DIMENSIONS:
            raise ValueError("Set RAG dimensions from 1 to 2000.")
        if (type(allowed_sources) not in (list, tuple) or len(allowed_sources) > _MAX_SOURCES
                or any(type(source) is not str or source == _LEGACY or not _SOURCE_ID.fullmatch(source)
                       for source in allowed_sources)):
            raise ValueError("Configure up to 128 lowercase RAG source IDs, excluding the reserved legacy ID.")
        self._sources = frozenset(allowed_sources)
        self._db = db
        self._embedder = embedder
        self._dimensions = dimensions
        self._texts: OrderedDict[tuple[str, str, str], SourceText] = OrderedDict()
        self._cached = 0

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
        """Replace a tenant's legacy document and assign its next version."""
        tenant = _tenant()
        await self._replace(tenant, document, chunks, _LEGACY, 1, None)

    async def ingest(
        self, document: str, chunks: Sequence[str], *, source: str, version: int, dated: date, media_type: str,
    ) -> None:
        """Replace a source-managed document only with a strictly newer version."""
        tenant = _tenant()
        if type(source) is not str or not _SOURCE_ID.fullmatch(source) or source not in self._sources:
            raise Invalid("Use a RAG source ID configured for this application.")
        if type(media_type) is not str or media_type != "text/plain":
            raise Invalid("Supply RAG chunks as text/plain.")
        if type(version) is not int or not 1 <= version <= _MAX_VERSION:
            raise Invalid("Supply a positive signed 64-bit RAG version.")
        if type(dated) is not date:
            raise Invalid("Supply a document date.")
        await self._replace(tenant, document, chunks, source, version, dated)

    async def _replace(self, tenant, document, chunks, source, version, dated):
        _text(document, _MAX_ID_BYTES)
        if type(chunks) not in (list, tuple) or not 1 <= len(chunks) <= MAX_CHUNKS:
            raise Invalid("Supply from 1 to 128 text chunks.")
        chunks = tuple(chunks)
        if sum(_text(chunk, CHUNK_BYTES) for chunk in chunks) > TEXT_BYTES:
            raise Invalid("Keep a RAG document within 1 MiB.")
        vectors = await self._vectors(chunks)
        async with self._db.transaction():
            await self._set_tenant(tenant)
            rows, _ = await self._db._run(
                "INSERT INTO vector2_rag.documents AS stored (tenant, document, dimensions, source, version, dated) "
                "VALUES ($1, $2, $3, $4, $5, COALESCE($6::date, CURRENT_DATE)) "
                "ON CONFLICT (tenant, document) DO UPDATE SET dimensions = EXCLUDED.dimensions, "
                "version = CASE WHEN stored.source = 'legacy' THEN stored.version + 1 ELSE EXCLUDED.version END, "
                "dated = EXCLUDED.dated "
                "WHERE stored.source = EXCLUDED.source AND "
                "((stored.source = 'legacy' AND stored.version < 9223372036854775807) OR "
                "stored.version < EXCLUDED.version) "
                "RETURNING version",
                [tenant, document, self._dimensions, source, version, dated],
            )
            if not rows:
                raise Conflict("Use the document's existing RAG source and a newer version.")
            await self._db._run(
                "DELETE FROM vector2_rag.chunks WHERE tenant = $1 AND document = $2",
                [tenant, document],
            )
            await self._db._run(
                "INSERT INTO vector2_rag.chunks (tenant, document, position, version, content, embedding) "
                "SELECT $1, $2, parts.n, $5, parts.content, parts.embedding::public.vector "
                "FROM unnest($3::text[], $4::text[]) WITH ORDINALITY AS parts(content, embedding, n)",
                [tenant, document, list(chunks), vectors, rows[0]["version"]],
            )
            self._db._changed("vector2_rag.chunks")

    async def search(self, text: str, *, top_k: int = 5) -> list[Passage]:
        """Return the closest matching passages in the authenticated tenant."""
        rows = await self._search(_tenant(), text, top_k)
        return [Passage(row["document"], row["position"] - 1, row["content"], row["distance"])
                for row in rows]

    async def context(
        self, text: str, *, token_budget: int, min_score: float = 0.2, top_k: int = 20,
        source: str | None = None,
    ) -> RagContext:
        """Quote matching excerpts as data within a conservative UTF-8 byte budget."""
        tenant = _tenant()
        if type(token_budget) is not int or not 1 <= token_budget <= MAX_CONTEXT_TOKENS:
            raise Invalid("Set the RAG context token budget from 1 to 65536.")
        if type(min_score) not in (int, float) or not -1 <= min_score <= 1:
            raise Invalid("Set the minimum cosine similarity from -1 to 1.")
        rows = await self._search(tenant, text, top_k, metadata=True, source=self._source(source))
        quoted = []
        citations = []
        seen = set()
        remaining = token_budget - len(_CONTEXT_PREFIX.encode("utf-8"))
        for row in rows:
            content = row["content"]
            if 1 - row["distance"] < min_score or content in seen:
                continue
            entry = json.dumps({"citation": len(citations) + 1, "text": content}, ensure_ascii=True) + "\n"
            size = len(entry.encode("utf-8"))
            if size > remaining:
                continue
            remaining -= size
            seen.add(content)
            quoted.append(entry)
            citations.append(Citation(row["document"], row["position"] - 1, row["source"], row["version"],
                                      row["dated"], tenant))
        if not quoted:
            return RagContext("", (), 0)
        return RagContext(_CONTEXT_PREFIX + "".join(quoted), tuple(citations), token_budget - remaining)

    def _source(self, source):
        """None searches every source. A named source must be configured for the application."""
        if source is None:
            return None
        if type(source) is not str or source not in self._sources:
            raise Invalid("Use a RAG source ID configured for this application.")
        return source

    async def _search(self, tenant, text, top_k, *, metadata=False, source=None):
        _text(text, CHUNK_BYTES)
        if type(top_k) is not int or not 1 <= top_k <= MAX_TOP_K:
            raise Invalid("Set RAG top_k from 1 to 100.")
        vector, = await self._vectors((text,))
        async with self._db.transaction():
            await self._set_tenant(tenant)
            # The source filter sits inside the shortlist, so LIMIT counts only matching chunks.
            shortlist = (
                "SELECT tenant, document, position, content, version, "
                "embedding OPERATOR(public.<=>) $2::text::public.vector AS distance "
                "FROM vector2_rag.chunks "
                "WHERE tenant = $1 AND public.vector_dims(embedding) = $3::int8 "
                "AND ($5::text IS NULL OR document IN (SELECT d.document FROM vector2_rag.documents AS d "
                "WHERE d.tenant = $1 AND d.source = $5::text)) "
                "ORDER BY distance, document, position LIMIT $4"
            )
            sql = shortlist
            if metadata:
                sql = (
                    "SELECT h.document, h.position, h.content, h.distance, h.version, d.source, d.dated "
                    f"FROM ({shortlist}) AS h JOIN vector2_rag.documents AS d "
                    "ON d.tenant = h.tenant AND d.document = h.document AND d.version = h.version "
                    "ORDER BY h.distance, h.document, h.position"
                )
            rows, _ = await self._db._run(sql, [tenant, vector, self._dimensions, top_k, source])
        return rows

    async def source_text(self, source: str, *, limit: int) -> SourceText:
        """Every chunk of one configured source for the caller's tenant, quoted as data.

        One snapshot holds the document names, versions, dates and sizes. The size is checked
        in SQL against `limit` before any chunk is read. Chunks are read only on a cache miss,
        in the same snapshot. The key is the tenant, the source and the digest of the versions,
        so an update of any document is a different key.
        """
        tenant = _tenant()
        source = self._source(source)
        if source is None:
            raise Invalid("Use a RAG source ID configured for this application.")
        async with self._db.transaction("repeatable read", read_only=True):
            await self._set_tenant(tenant)
            documents, _ = await self._db._run(
                "SELECT d.document, d.version, d.dated, count(c.position) AS chunks, "
                "coalesce(sum(octet_length(c.content)), 0) AS bytes "
                "FROM vector2_rag.documents AS d LEFT JOIN vector2_rag.chunks AS c "
                "ON c.tenant = d.tenant AND c.document = d.document AND c.version = d.version "
                "WHERE d.tenant = $1 AND d.source = $2 "
                "GROUP BY d.document, d.version, d.dated ORDER BY d.document",
                [tenant, source],
            )
            size = sum(int(row["bytes"]) + int(row["chunks"]) * _QUOTE_OVERHEAD for row in documents)
            if size > limit:
                raise Invalid("The RAG source is larger than this call allows. Use @rag for it.")
            digest = hashlib.sha256(json.dumps(
                [[row["document"], row["version"], row["dated"].isoformat(), int(row["chunks"]), int(row["bytes"])]
                 for row in documents], ensure_ascii=True, separators=(",", ":")).encode("utf-8")).hexdigest()
            key = (tenant, source, digest)
            if (found := self._texts.get(key)) is not None:
                self._texts.move_to_end(key)
                return found
            rows = []
            if documents:
                rows, _ = await self._db._run(
                    "SELECT d.document, d.version, d.dated, c.position, c.content "
                    "FROM vector2_rag.documents AS d JOIN vector2_rag.chunks AS c "
                    "ON c.tenant = d.tenant AND c.document = d.document AND c.version = d.version "
                    "WHERE d.tenant = $1 AND d.source = $2 ORDER BY d.document, c.position",
                    [tenant, source],
                )
        quoted, citations = [], []
        for row in rows:
            quoted.append(json.dumps({"citation": len(citations) + 1, "text": row["content"]}, ensure_ascii=True) + "\n")
            citations.append(Citation(row["document"], row["position"] - 1, source, row["version"], row["dated"], tenant))
        text = _CONTEXT_PREFIX + "".join(quoted) if quoted else ""
        built = SourceText(text, tuple(citations), digest)
        size = len(text.encode("utf-8"))
        if size > limit:
            raise Invalid("The RAG source is larger than this call allows. Use @rag for it.")
        # Another request may have stored the same key while this one was reading: count it once.
        if size <= MAX_CACHED_BYTES and key not in self._texts:
            self._texts[key] = built
            self._cached += size
            while self._cached > MAX_CACHED_BYTES:
                _, old = self._texts.popitem(last=False)
                self._cached -= len(old.quoted_text.encode("utf-8"))
        return built


class RagPart(Part):
    """What the core asks about `Rag`, which `[ai]` configures. Read and checked when a unit first asks."""

    def provide(self, wanted, graph, need):
        if not is_class(wanted, "vector2.rag", "Rag"):
            return None
        from vector2.ai import settings as ai_settings
        from vector2.ai.gateway import AI

        found = graph.read("ai", ai_settings.AiSettings, need)
        db = graph.find(Db, need, "app")
        gateway = graph.find(AI, need, "app")
        node = Node("Rag", "function", wanted, "app", lambda db, ai: ai_settings.rag(found, db, ai))
        node.needs.update(db=db, ai=gateway)
        return node


register(RagPart())
