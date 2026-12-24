"""The `[ai]` section of vector.toml, and the objects it builds. Keys come from the vault only."""

from collections.abc import Callable, Sequence
from typing import Annotated, Any, Literal
from uuid import uuid4

from vector2.ai.gateway import AI, Llm
from vector2.ai.ledger import Alert, AlertPolicy, Ledger, Quota
from vector2.ai.memory import Memory
from vector2.ai.providers import Anthropic, Gemini, OpenAI
from vector2.ai.redact import KINDS, Privacy
from vector2.config.secret import Secret
from vector2.config.settings import settings
from vector2.core.errors import Invalid, StartupError
from vector2.core.unit import MaxLen, Range
from vector2.data.db import Db
from vector2.rag import Rag


@settings("ai")
class AiSettings:
    provider: Literal["openai", "anthropic", "gemini"]
    model: str
    api_key: Secret | None = None
    # Only for an OpenAI-compatible server such as vLLM. HTTPS, or plain HTTP to a loopback address.
    base_url: str = ""
    max_input: Annotated[int, Range(1, 262144)] = 8192
    max_output: Annotated[int, Range(1, 16384)] = 512
    # Micro-units per token, as the gateway's Llm class needs them.
    input_price: Annotated[int, Range(0, 1000000)] = 0
    output_price: Annotated[int, Range(0, 1000000)] = 0
    # Optional cache-hit and cache-write rates. Unset, they bill at input_price.
    cached_input_price: Annotated[int, Range(0, 1000000)] | None = None
    cache_write_price: Annotated[int, Range(0, 1000000)] | None = None
    embedding_provider: Literal["openai", "gemini"] = "openai"
    embedding_model: str = ""
    embedding_api_key: Secret | None = None
    # Only for an OpenAI-compatible embeddings server. HTTPS only.
    embedding_base_url: str = ""
    embedding_dimensions: Annotated[int, Range(1, 2000)] = 1536
    embedding_max_input: Annotated[int, Range(1, 262144)] = 8192
    embedding_price: Annotated[int, Range(0, 1000000)] = 0
    # Chunks that a RAG source may hold. Ingest refuses other sources.
    sources: Annotated[list[str], MaxLen(128)] | None = None
    timeout: str = "20s"
    retries: Annotated[int, Range(0, 3)] = 1
    # One quota for the tenant and one for each user. Tokens are reserved at the full limits.
    requests_per_minute: Annotated[int, Range(1, 10000)] = 60
    tokens: Annotated[int, Range(1, 1000000000)] = 32768
    parallel: Annotated[int, Range(1, 1024)] = 4
    daily_cost: Annotated[int, Range(0, 1000000000000000)] = 1000000
    monthly_cost: Annotated[int, Range(0, 1000000000000000)] = 10000000
    # Replace these kinds of text before it leaves the process: "email", "phone". Off when unset.
    redact: Annotated[list[str], MaxLen(2)] | None = None
    # The key for placeholders, from the vault. Required, and at least 32 characters, when redact is set.
    redact_key: Secret | None = None
    # Warn when settled spend reaches this share of the daily or monthly budget. 0 turns it off.
    budget_warning: Annotated[float, Range(0, 1)] = 0.8
    # Warn when the last 15 minutes reach this many times the average 15 minutes of the day before. 0 turns it off.
    spike_factor: Annotated[float, Range(0, 1000)] = 3.0


def _provider(name: str, key: Secret | None, base: str, flavor: str | None, field: str):
    """A configured HTTPS adapter. A hosted provider needs its key from the vault."""
    if name == "openai":
        if base:
            try:
                return OpenAI(key, base=base)
            except ValueError as error:
                raise StartupError(f"[ai] {field}: {error}") from None
        if key is None:
            raise StartupError(f"[ai] {field} needs the secret ai.api_key. Use `vector secrets set ai.api_key --flavor {flavor}`")
        return OpenAI(key)
    if key is None:
        raise StartupError(f"[ai] {field} needs the secret ai.api_key. Use `vector secrets set ai.api_key --flavor {flavor}`")
    return Anthropic(key) if name == "anthropic" else Gemini(key)


def _llm(provider, name: str, **limits) -> Llm:
    try:
        return Llm(provider, name, **limits)
    except ValueError as error:
        raise StartupError(f"[ai] model {name!r}: {error}") from None


def check(found: AiSettings) -> None:
    """Refuse wrong combinations before anything is opened."""
    quota = Quota(requests_per_minute=found.requests_per_minute, tokens=found.tokens,
                  parallel=found.parallel, daily_cost=found.daily_cost, monthly_cost=found.monthly_cost)
    if quota.tokens < found.max_input + found.max_output:
        raise StartupError("[ai] tokens must cover max_input plus max_output, because each call reserves both")
    if quota.tokens < found.embedding_max_input:
        raise StartupError("[ai] tokens must cover embedding_max_input, because each embedding batch reserves it")
    if not found.embedding_model:
        raise StartupError("[ai] needs embedding_model when AI is used for RAG or memory")
    if found.base_url and found.provider != "openai":
        raise StartupError("[ai] base_url is only for provider = \"openai\" (an OpenAI-compatible server)")
    if found.embedding_base_url and found.embedding_provider != "openai":
        raise StartupError("[ai] embedding_base_url is only for embedding_provider = \"openai\"")
    privacy(found)
    alerts(found)


def models(found: AiSettings, flavor: str | None) -> tuple[Llm, Llm]:
    """Check the settings and build the provider adapters now, so a mistake fails at startup.

    No connection is opened here, and no database is needed."""
    check(found)
    _redact_key_required(found, flavor)
    chat = _provider(found.provider, found.api_key, found.base_url, flavor, "provider")
    embedding = _provider(found.embedding_provider, found.embedding_api_key or found.api_key,
                          found.embedding_base_url, flavor, "embedding_provider")
    model = _llm(chat, found.model, max_input=found.max_input, max_output=found.max_output,
                 input_price=found.input_price, output_price=found.output_price,
                 cached_input_price=found.cached_input_price, cache_write_price=found.cache_write_price)
    embed = _llm(embedding, found.embedding_model, max_input=found.embedding_max_input, max_output=1,
                 input_price=found.embedding_price)
    _quota(found)
    return model, embed


def _quota(found: AiSettings) -> Quota:
    try:
        return Quota(requests_per_minute=found.requests_per_minute, tokens=found.tokens,
                     parallel=found.parallel, daily_cost=found.daily_cost, monthly_cost=found.monthly_cost)
    except ValueError as error:
        raise StartupError(f"[ai] {error}") from None


def privacy(found: AiSettings, literals: Callable[[], Sequence[str]] | None = None) -> Privacy:
    """The `[ai] redact` kinds, the placeholder key, and the app's literal-string hook, if it gives one."""
    kinds = tuple(found.redact or ())
    if any(kind not in KINDS for kind in kinds) or len(set(kinds)) != len(kinds):
        raise StartupError(f"[ai] redact takes each of {', '.join(KINDS)} at most once")
    try:
        return Privacy(kinds, literals, key=found.redact_key if kinds or literals else None)
    except ValueError as error:
        raise StartupError(f"[ai] {error}") from None


def _redact_key_required(found: AiSettings, flavor: str | None, hook: bool = False) -> None:
    if (found.redact or hook) and found.redact_key is None:
        raise StartupError("[ai] redact needs the secret ai.redact_key (at least 32 characters). "
                           f"Use `vector secrets set ai.redact_key --flavor {flavor}`")


def alerts(found: AiSettings) -> AlertPolicy:
    try:
        return AlertPolicy(found.budget_warning, found.spike_factor)
    except ValueError as error:
        raise StartupError(f"[ai] {error}") from None


def gateway(found: AiSettings, db: Db, models_: tuple[Llm, Llm], *,
            literals: Callable[[], Sequence[str]] | None = None,
            on_alert: Callable[[Alert], Any] | None = None) -> AI:
    """The model gateway: chat and embeddings, metered in the PostgreSQL ledger.

    `literals` and `on_alert` are the app's typed hooks. See `vector2.ai.redact` and `vector2.ai.usage`."""
    _redact_key_required(found, "FLAVOR", hook=literals is not None)
    quota = _quota(found)
    model, embed = models_
    return AI(Ledger(db), tenant=quota, user=quota, timeout=found.timeout, retries=found.retries,
              model=model, embedding=embed, privacy=privacy(found, literals), alerts=alerts(found),
              on_alert=on_alert)


class GatewayEmbedder:
    """Rag's embedder. Every embedding goes through the gateway, so it is metered and limited."""

    def __init__(self, ai: AI, model: Llm):
        self._ai, self._model = ai, model

    async def embed(self, texts):
        """Embed in batches that fit the embedding model's input limit, in input order."""
        texts = list(texts)
        groups, current, size = [], [], 0
        for text in texts:
            cost = len(text.encode("utf-8")) + 16
            if cost + 32 > self._model.max_input:
                raise Invalid("A RAG chunk is larger than the embedding model's input limit.")
            if current and size + cost + 32 > self._model.max_input:
                groups.append(current)
                current, size = [], 0
            current.append(text)
            size += cost
        if current:
            groups.append(current)
        vectors = []
        for group in groups:
            vectors.extend(await self._ai.embed(self._model, group, key=f"embed-{uuid4().hex}"))
        return vectors


def memory(found: AiSettings, db: Db, ai: AI) -> Memory:
    """Per-user memory over pgvector, with embeddings from the gateway."""
    return Memory(db, GatewayEmbedder(ai, ai.embedding), dimensions=found.embedding_dimensions)


def rag(found: AiSettings, db: Db, ai: AI) -> Rag:
    """Retrieval over pgvector, with embeddings from the gateway."""
    return Rag(db, GatewayEmbedder(ai, ai.embedding), dimensions=found.embedding_dimensions,
               allowed_sources=tuple(found.sources or ()))
