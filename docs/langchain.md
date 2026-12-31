# LangChain and LangGraph

The module `langchain` lets a LangGraph graph use the model gateway and the routes of the app.

```toml
[modules]
use = ["ai", "langchain"]
```

```
uv add langchain-core langgraph
```

```python
from langgraph.prebuilt import create_react_agent
from vector2.langchain import app_tools, chat_model

@command
async def ask(self, body: Question) -> Answer:
    tools = await app_tools(["Orders.get"], writes=["Orders.cancel"], approve=self.approve)
    graph = create_react_agent(chat_model(), tools)
    ...
```

- Everything runs inside a request, with the rights of its caller. The engine checks each tool call again.
- A tool is only a route that you name. A route that changes something goes into `writes`, and `approve` is asked
  before each call of it. It gets the name as the model sees it, with `__` for the dot (`Orders__cancel`), and the
  arguments. These are not the stored approvals of the module `agents`.
- Do not name routes that approve something.
- Model calls count against the quota and limits of `[ai]`.
- Only async methods (`ainvoke`, `astream` gives the whole answer at once). Messages are plain text, in any
  order, so a graph with a memory goes on after tool calls. Every tool call needs its result before the next message.
