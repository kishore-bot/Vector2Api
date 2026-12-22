"""NLWeb: a natural-language `ask` over a site's data, backed by the existing RAG search.

Spec: NLWeb (open project). UNVERIFIED: the request and reply shape here is minimal and ours:
request {"query": str, "top_k": int} and reply {"query", "results": [{"document", "index", "text", "distance"}]}.
The NLWeb spec's schema.org item format is not produced yet.

`ask_operation` declares the operation `nlweb.ask`. It needs the permission `rag:search`, is
exposed to `nlweb` only, and runs the search you pass in (normally `Rag.search`, which reads
the tenant from the current request). Results are data: the caller is told to treat them as quotes.
"""

from collections.abc import Awaitable, Callable
from dataclasses import dataclass, field
from typing import Annotated

from vector2.core.unit import MaxLen, Range, command, unit
from vector2.protocols.policy import Operation
from vector2.rag import Rag

ASK = "nlweb.ask"
MAX_QUERY = 500
MAX_TOP_K = 10
MAX_TEXT = 1000

Search = Callable[..., Awaitable[list]]


def ask_operation(search: Search, *, permission: str = "rag:search") -> Operation:
    """Build the `nlweb.ask` operation over a search function such as `Rag.search`."""

    async def handler(arguments: dict, caller) -> dict:
        query = arguments["query"].strip()
        if not query or len(query) > MAX_QUERY:
            raise ValueError(f"Send a query of 1 to {MAX_QUERY} characters")
        top_k = arguments.get("top_k", 5)
        if not 1 <= top_k <= MAX_TOP_K:
            raise ValueError(f"Ask for 1 to {MAX_TOP_K} results")
        passages = await search(query, top_k=top_k)
        return {
            "query": query,
            "results": [
                {"document": p.document, "index": p.index, "text": p.text[:MAX_TEXT],
                 "distance": round(float(p.distance), 6)}
                for p in passages
            ],
        }

    return Operation(
        name=ASK,
        handler=handler,
        permission=permission,
        params={"query": str, "top_k": int},
        required=frozenset({"query"}),
        expose=frozenset({"nlweb"}),
        description="Answer a natural-language question from this tenant's documents.",
    )


@dataclass(frozen=True, slots=True)
class AskRequest:
    """The POST body of `/nlweb/ask`."""

    query: Annotated[str, MaxLen(MAX_QUERY)]
    top_k: Annotated[int, Range(1, MAX_TOP_K)] = 5


@dataclass(frozen=True, slots=True)
class AskHit:
    document: str
    index: int
    text: str
    distance: float


@dataclass(frozen=True, slots=True)
class AskAnswer:
    query: str
    results: list[AskHit] = field(default_factory=list)


def nlweb_unit(*, path: str = "/nlweb") -> type:
    """A unit with `POST /nlweb/ask`, typed so the framework accepts it. Opt-in: add it to the App.

    It needs a `Rag` provided to the app (`App(..., provide=[rag])`). The tenant is the one of the
    verified caller, read by `Rag.search` from the request. It never comes from the body.
    The `nlweb:ask` permission is `rag:search`, the same as the operation above.
    """

    @unit(path=path)
    class NlWeb:
        rag: Rag

        @command(path="/ask", allow="rag:search")
        async def ask(self, request: AskRequest) -> AskAnswer:
            passages = await self.rag.search(request.query, top_k=request.top_k)
            return AskAnswer(
                query=request.query,
                results=[AskHit(document=p.document, index=p.index, text=p.text[:MAX_TEXT],
                                distance=round(float(p.distance), 6)) for p in passages],
            )

    return NlWeb
