"""NLWeb: a natural-language `ask` over a site's data, backed by the existing RAG search.

Spec: NLWeb (open project). UNVERIFIED: the request and reply shape here is minimal and ours:
request {"query": str, "top_k": int} and reply {"query", "results": [{"document", "index", "text", "distance"}]}.
The NLWeb spec's schema.org item format is not produced yet.

`ask_operation` declares the operation `nlweb.ask`. It needs the permission `rag:search`, is
exposed to `nlweb` only, and runs the search you pass in (normally `Rag.search`, which reads
the tenant from the current request). Results are data: the caller is told to treat them as quotes.
"""

from collections.abc import Awaitable, Callable

from vector2.protocols.policy import Operation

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
