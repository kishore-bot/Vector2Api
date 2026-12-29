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


def _history(messages) -> list[tuple]:
    """The conversation as `ai.chat/1` reads it, in its order."""
    said: list[tuple] = []
    calls: dict[str, str] = {}
    for message in messages:
        if isinstance(message, ToolMessage):
            name = calls.get(message.tool_call_id)
            if name is None:
                raise ValueError("a tool message answers no tool call of the history")
            result = (message.tool_call_id, name, _text(message))
            if said and said[-1][0] == "results":
                said[-1][1].append(result)
            else:
                said.append(("results", [result]))
            continue
        role = next((role for kind, role in _ROLES if isinstance(message, kind)), None)
        if role is None:
            raise ValueError("the gateway takes system, user, assistant and tool messages")
        made = message.tool_calls if isinstance(message, AIMessage) else []
        text = _text(message)
        if text or not made:
            said.append((role, text, False))
        if made:
            calls.update((call["id"], call["name"]) for call in made)
            said.append(("calls", [(call["id"], call["name"], json.dumps(call["args"])) for call in made]))
    return said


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
        options: list[tuple] = []
        if self.max_output is not None:
            options.append(("max_output", self.max_output))
        if self.temperature is not None:
            options.append(("temperature", float(self.temperature)))
        if gateway_tools:
            options.append(("tools", list(gateway_tools)))
        args = (_loop.asker.get(), self.profile, _history(messages), options)
        text, calls, usage, stopped = await _engine.module_ask("ai.chat/1", args, None, "")
        answer = AIMessage(
            content=text,
            tool_calls=[{"id": ident, "name": name, "args": json.loads(arguments)} for ident, name, arguments in calls],
            usage_metadata={"input_tokens": usage[0], "output_tokens": usage[1], "total_tokens": usage[0] + usage[1]},
            response_metadata={"finish_reason": stopped},
        )
        return ChatResult(generations=[ChatGeneration(message=answer)])
