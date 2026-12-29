"""LangChain and LangGraph with the rights of the caller: the module `langchain`.

    from vector2.langchain import app_tools, chat_model

    model = chat_model()                       # the gateway `[ai]`
    tools = await app_tools(["Orders.get"])
    graph = create_react_agent(model, tools)

Inside a request only: the caller is read from it at every call. Model calls go
through the module `ai`, so its quota, prices and limits count. Tools are routes
of the app, checked by the engine at each call. Needs `langchain-core`.
"""

from collections.abc import Sequence

__all__ = ["app_tools", "chat_model"]


def _need_langchain() -> None:
    from importlib.util import find_spec

    if find_spec("langchain_core") is None:
        raise ImportError("vector2.langchain needs the package langchain-core. Run: uv add langchain-core")


def chat_model(profile: str = "", *, max_output: int | None = None, temperature: float | None = None):
    """A LangChain chat model that asks `[ai]`, or `[ai.PROFILE]`. Async methods only."""
    _need_langchain()
    from vector2.langchain._chat import GatewayChat

    return GatewayChat(profile=profile, max_output=max_output, temperature=temperature)


async def app_tools(reads: Sequence[str] = (), *, writes: Sequence[str] = (), approve=None) -> list:
    """Routes of the app as LangChain tools, those that the caller may use.

    `reads` are routes that only read, as "Class.method". A route that changes
    something goes into `writes`, and then `approve(name, arguments)` is asked
    before each call: it returns True to run it (it may be `async`, or call the
    `interrupt` of LangGraph). Do not name routes that approve something."""
    _need_langchain()
    from vector2.langchain._tools import make

    if isinstance(reads, str) or isinstance(writes, str):
        raise TypeError('name the routes in a list, such as app_tools(["Orders.get"])')
    if writes and approve is None:
        raise TypeError("writes= needs approve=, the function that says yes to each call")
    return await make(list(reads), list(writes), approve)
