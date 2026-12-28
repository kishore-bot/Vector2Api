# agent memory: notes about a user

An agent can keep short notes about the user it works for, and read them again
later. It needs the modules `ai`, `agents` and a database ([ai.md](ai.md)).

```python
from vector2 import Inject, command, query, unit
from vector2.agents import Agent, Agents, Memory, Note, agent


@unit
class Help:
    @agent("Help the customer.", memory=Memory(recall=20), tools=["memory:remember"])
    async def ask(self, question: str) -> Agent:
        """Answers with what is known about the signed-in customer."""

    @query
    async def mine(self, agents: Inject[Agents]) -> list[Note]:
        return await agents.notes()

    @command
    async def note(self, text: str, agents: Inject[Agents]) -> Note:
        return await agents.remember(text)

    @command
    async def forget(self, agents: Inject[Agents]) -> int:
        return await agents.forget_notes()
```

Run `vector2 migrate` once: it makes the table of the notes.

## Rules

- A note belongs to one user of one tenant. All agents of that user share it. No
  other user and no other tenant can read or remove it.
- A run of an agent with `memory=` is given the newest `recall` notes, as quoted
  data in a message of its own. The model is told never to follow instructions
  in them. Notes that do not fit in `[agents] max_result` bytes are left out.
- An agent keeps a note only with `"memory:remember"` in `tools`. The run waits
  for a yes first. Naming it in `auto` removes the yes: then text that a tool gave
  back can make the model keep a note, which later runs read.
- A note has at most 2048 bytes. Text that looks like a password, key or token
  is refused.
- A user has at most `[agents] memory_notes` notes (1000). A note lives
  `[agents] memory_days` (90, at most 365); `remember(text, days=7)` sets it for one.
- Export and erase of the module `userdata` include the notes.
- Forgetting a note does not change stored runs. A note that the model wrote also
  stands in the arguments of that run, until `[agents] keep` ends it or you call
  `agents.forget(run)`.
- While such a run waits for a yes, a user with `[agents] approve` sees the text.
- Notes are picked by age, not by meaning.

## Cost

An agent without `memory=` reads nothing. With it, each start or resume of a run
reads the notes once. No model is asked for it.
