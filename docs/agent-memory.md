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
- A run of an agent with `memory=` is given `recall` notes, the newest ones
  unless you write `by="meaning"` ([below](#by-meaning)), as quoted
  data in a message of its own. The model is told never to follow instructions
  in them. Notes that do not fit in `[agents] max_result` bytes, or in half of the
  `max_input` of the profile, are left out.
- An agent keeps a note only with `"memory:remember"` in `tools`. The run waits
  for a yes first. Naming it in `auto` removes the yes: then text that a tool gave
  back can make the model keep a note, which later runs read.
- A note has at most 2048 bytes. Text that looks like a password, key or token
  is refused.
- A user has at most `[agents] memory_notes` notes (1000). A note lives
  `[agents] memory_days` (90, at most 365); `remember(text, days=7)` sets it for one.
- Export and erase of the module `userdata` include the notes. A vector lies in
  the row of its note: erase, `forget` and the days of life remove both, and the
  export names the model (`vector_model`), not the numbers made from the text.
- Forgetting a note does not change stored runs. A note that the model wrote also
  stands in the arguments of that run, until `[agents] keep` ends it or you call
  `agents.forget(run)`.
- While such a run waits for a yes, a user with `[agents] approve` sees the text.

## By meaning

`Memory(recall=20, by="meaning")` gives the notes closest to the question, and
of `recall` at most a quarter (never more than 3) to the newest. It needs
`embedding_model` in `[ai]`, else the app does not start:

```toml
[ai]
provider = "openai"
model = "my-model"
embedding_model = "my-embedder"

[agents]
memory_profile = ""   # another [ai.NAME] embeds the notes, if you name it
```

- A note is stored first and embedded in the same call. When the provider is
  down or says 429, the note is kept and a later run embeds it, together with
  its question, in one call. Meanwhile a run is given the newest notes.
- With another `embedding_model` the notes are embedded again, never compared
  with vectors of the old one. A large backlog takes a few runs: one call holds
  `embedding_max_input`.
- Text that looks like a secret is refused before it is stored, so it never
  reaches the provider. `redact` of the profile holds for notes and questions.
- It works on every database that agents work on: the notes of one user (at most
  1,000) are compared in the server.

## Cost

An agent without `memory=` reads nothing. With `by="newest"` (the default) each
start or resume of a run reads the newest notes, and no model is asked. With
`by="meaning"` it reads all notes of the user with their vectors (4 KB each at
1024 numbers) and makes one embedding call, unless the user has no note; storing
a note makes one more. The gateway charges the user for each call as
`embedding_max_input` tokens against `[ai] tokens`, at `embedding_price`: raise
`tokens` from its 32768, or a fourth call in a minute gets 429.
