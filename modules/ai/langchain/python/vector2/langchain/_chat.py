"""The gateway as a LangChain chat model. `ai.chat/1` does the call, so the
quota and limits of `[ai]` count."""

import json

from langchain_core.language_models import BaseChatModel
from langchain_core.messages import AIMessage, HumanMessage, SystemMessage, ToolMessage
from langchain_core.outputs import ChatGeneration, ChatResult
from langchain_core.utils.function_calling import convert_to_openai_tool

from vector2 import _engine, _loop

_ROLES = ((SystemMessage, "system"), (HumanMessage, "user"), (AIMessage, "assistant"))


def _text(message) -> str:
    if not isinstance(message.content, str):
        raise ValueError("the gateway takes messages of plain text")
    return message.content


def _history(messages) -> tuple[list, list]:
    """`(texts, turns)`. The gateway takes all text messages first and then the
    tool turns, so a text after a tool turn cannot be said and is refused."""
    texts: list[tuple] = []
    turns: list[tuple] = []
    calls: dict[str, str] = {}
    results: list[tuple] = []

    def close() -> None:
        if results:
            turns.append(("results", list(results)))
            results.clear()

    for message in messages:
        if isinstance(message, ToolMessage):
            name = calls.get(message.tool_call_id)
            if name is None:
                raise ValueError("a tool message answers no tool call of the history")
            results.append((message.tool_call_id, name, _text(message)))
        elif isinstance(message, AIMessage) and message.tool_calls:
            # Text beside tool calls is not replayed.
            close()
            made = [(call["id"], call["name"], json.dumps(call["args"])) for call in message.tool_calls]
            calls.update((ident, name) for ident, name, _ in made)
            turns.append(("calls", made))
        else:
            role = next((role for kind, role in _ROLES if isinstance(message, kind)), None)
            if role is None:
                raise ValueError("the gateway takes system, user, assistant and tool messages")
            if turns:
                raise ValueError("the gateway cannot take a text message after a tool call. Start a new history.")
            texts.append((role, _text(message), False))
    close()
    return texts, turns


class GatewayChat(BaseChatModel):
    profile: str = ""
    max_output: int | None = None
    temperature: float | None = None

    @property
    def _llm_type(self) -> str:
        return "vector2"

    def _generate(self, messages, stop=None, run_manager=None, **kwargs):
        raise NotImplementedError("use ainvoke inside a request: the gateway is async")

    def bind_tools(self, tools, *, tool_choice=None, **kwargs):
        if tool_choice not in (None, "auto") or kwargs:
            raise ValueError("the gateway lets the model choose its tools: leave tool_choice out")
        made = []
        for tool in tools:
            function = convert_to_openai_tool(tool)["function"]
            schema = json.dumps(function.get("parameters") or {"type": "object", "properties": {}})
            made.append((function["name"], function.get("description", ""), schema))
        return self.bind(gateway_tools=made)

    async def _agenerate(self, messages, stop=None, run_manager=None, gateway_tools=(), **kwargs):
        if stop or kwargs:
            raise ValueError("set the limits of the model in [ai]: stop and other options are not taken")
        texts, options = _history(messages)
        if self.max_output is not None:
            options.append(("max_output", self.max_output))
        if self.temperature is not None:
            options.append(("temperature", float(self.temperature)))
        if gateway_tools:
            options.append(("tools", list(gateway_tools)))
        args = (_loop.asker.get(), self.profile, texts, options)
        text, calls, usage, stopped = await _engine.module_ask("ai.chat/1", args, None, "")
        answer = AIMessage(
            content=text,
            tool_calls=[{"id": ident, "name": name, "args": json.loads(arguments)} for ident, name, arguments in calls],
            usage_metadata={"input_tokens": usage[0], "output_tokens": usage[1], "total_tokens": usage[0] + usage[1]},
            response_metadata={"finish_reason": stopped},
        )
        return ChatResult(generations=[ChatGeneration(message=answer)])
