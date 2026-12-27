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
  before each call of it. These are not the stored approvals of the module `agents`.
- Do not name routes that approve something.
- Model calls count against the quota and limits of `[ai]`.
- Only async methods (`ainvoke`, `astream` gives the whole answer at once). Messages are plain text. A text message
  cannot follow a tool call in one history. Text beside a tool call is not sent back to the model.
