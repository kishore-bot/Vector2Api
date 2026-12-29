"""Routes of the app as LangChain tools. The checks are made in Rust."""

import inspect
import json

from langchain_core.tools import StructuredTool

from vector2 import _engine, _loop


async def make(reads: list[str], writes: list[str], approve) -> list[StructuredTool]:
    rows = await _engine.module_ask("langchain.tools/1", (_loop.asker.get(), reads, writes), None, "")

    def tool(name: str, about: str, schema: str, changes: bool) -> StructuredTool:
        async def run(**arguments) -> str:
            if changes:
                said = approve(name, arguments)
                if inspect.isawaitable(said):
                    said = await said
                if said is not True:
                    return "The user said no to this call. Nothing was done."
            args = (_loop.asker.get(), reads, writes, name, json.dumps(arguments, allow_nan=False))
            status, text = await _engine.module_ask("langchain.call/1", args, None, "")
            return text if status < 400 else f"The call failed with status {status}: {text}"

        return StructuredTool(name=name, description=about or name, args_schema=json.loads(schema), coroutine=run)

    return [tool(*row) for row in rows]
