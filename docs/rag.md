# RAG: answers from your own documents

The module `rag` stores your texts in PostgreSQL with pgvector, finds the parts
that fit a question and lets a model answer from them, with the sources. Each
tenant sees only its own documents. It needs `ai` ([ai.md](ai.md)) and a
PostgreSQL with pgvector 0.8 or newer; other databases do not work. Take 0.8.7 or
newer: [earlier versions](https://github.com/pgvector/pgvector/blob/master/CHANGELOG.md)
have faults in memory while they build an index.

```toml
[server]
http_tcp = true
[modules]
use = ["db", "postgres", "ai", "rag"]
[db]
kind = "postgres"
name = "shop"
host = "127.0.0.1"
user = "shop"
tls = "off"
[ai]
provider = "openai"
model = "my-model"
base_url = "http://127.0.0.1:9000/v1"             # a model server on this computer
embedding_model = "my-embedder"
embedding_base_url = "http://127.0.0.1:9000/v1"
tokens = 200000                                    # see Limits
[rag]
model = "my-embedder"                              # the same as embedding_model
dimensions = 256                                   # the size of its vectors
sources = ["manuals"]
```

```python
from dataclasses import dataclass

from vector2 import App, Caller, command, query, unit
from vector2.rag import Answer, Passage, Rag, rag


@dataclass
class Manual:
    name: str
    text: str
    version: int


@unit
class Manuals:
    docs: Rag

    @command(allow="manuals:write")
    async def upload(self, new: Manual) -> str:
        done = await self.docs.put(new.name, new.text, source="manuals", version=new.version)
        return done.state

    @rag("manuals", instruct="Answer briefly, only from the manuals.", allow="manuals:read")
    async def ask(self, question: str) -> Answer:
        """Answers a question about our products."""

    @query(allow="manuals:read")
    async def search(self, question: str) -> list[Passage]:
        return await self.docs.search(question, top_k=3)


app = App(Manuals, tokens={
    "ann-token": Caller("shop", "ann", ("manuals:read", "manuals:write")),
    "eve-token": Caller("other", "eve", ("manuals:read",)),
})
```

Run `vector2 migrate` once, then `vector2 dev` (`tokens=` works in `dev` only).

## What you see

`POST /manuals/upload` with `{"name":"kettle","text":"...","version":1}` answers
`"stored"`. `POST /manuals/ask` with `{"question":"How do I clean the kettle?"}`
answers `text`, `sources` (`document`, `index`, `source`, `version`, `dated`),
`found` and `usage`. With nothing close enough no model is asked: `found` is
false. `sources` holds only what the model cites with `[1]` in its text: when it
cites nothing, `sources` is empty and `found` is still true.

## `Rag`

`put(document, text, source=, version=, dated=)`, `remove(document)`,
`search(question, top_k=5, sources=, since=, until=, by="both")` (`top_k` 1 to 100),
`context(question, budget=)` and `text(source)` for your own model call. A
`put` replaces a document only with a higher `version`. A `remove` that happens
while a `put` of the document is embedding wins: that `put` answers 409. `@rag(source,
instruct=, top_k=5, min_score=0.2)` takes `top_k` up to 20; `@cag(source,
instruct=)` sends the whole of one small source.

## Words and meaning

A search by meaning misses exact names, numbers and codes (`E_CONFLICT`,
`XR-200`), so a search also looks for the words, in one trip to the database.
`by=` picks: `"both"` (default), `"meaning"`, or `"words"`, which asks no
embedding model: it costs nothing and works while the provider is down.
`@rag`, `context` and the agent tool `rag:source` use `"both"`. A `Passage` says
how it was found (`found_by`); its `score` is the cosine similarity, `None` with
`by="words"`.

- A chunk needs only one word of the question. A rare word weighs more than a
  common one. At most 64 words count, those with a digit or `_` first.
- The two lists are joined by rank, not by score: a cosine and a word weight
  have no common scale ([reciprocal rank fusion](https://plg.uwaterloo.ca/~gvcormac/cormacksigir09-rrf.pdf),
  k = 60). The chunks with a code or number of the question count once more, so
  that chunks which only share filler words do not outvote them.
- `min_score` stays a cosine. A chunk under it is used only when the words hold
  it: it has a word of the question of three characters or more with a digit or
  `_`, or words of at least half the weight of all of them. So a question that
  shares only words like "the" still gives `found` false.
- `language` is a text search configuration of PostgreSQL (`SELECT cfgname FROM
  pg_ts_config`). `"simple"` takes words as they are and fits every language and
  codes. `"english"` and others also match other forms of a word. Run
  `vector2 migrate` after a change: it adds a column for the new one; drop the
  old `words_...` column by hand.
- Chinese, Japanese and Thai have no spaces, so PostgreSQL does not find their
  words; meaning still does.

### A large table

`vector2 migrate` adds a stored column and a GIN index to `v2_rag_chunks`, for
documents that are there too; nothing is embedded again. Do it in a quiet hour:

- Adding the column rewrites the table and all its indexes, the vector index
  too, under an exclusive lock: searches and puts wait until it ends, and the
  disk needs room for a second copy.
- Then the GIN index is built: puts wait, searches go on.

A migration step runs in a transaction, so the index is not built
`CONCURRENTLY`. Do not make the column or the index by hand: `vector2 migrate`
refuses a column that no step of its own added.

## Settings of `[rag]`

| Key | Default | Limit and meaning |
| --- | --- | --- |
| `model` | required | the `embedding_model` of `profile` |
| `dimensions` | required | 256, 384, 512, 768, 1024, 1536, 2000 or 3072 |
| `sources` | required | 1 to 128 ids: small letters, digits, `_`, `-` |
| `language` | `"simple"` | the text search configuration for words; 1 to 40 small letters, digits, `_` |
| `database` | `[db]` | the database of the tables |
| `profile`, `chat_profile` | `[ai]` | the `[ai.NAME]` that embeds, and that answers |
| `chunk_bytes`, `overlap_bytes` | 2000, 200 | 64 to 16384; at most half a chunk |
| `embed_batch_bytes`, `embed_parallel` | 8000, 2 | 256 to 262144 (at least a chunk and 48); 1 to 16 |
| `job_bytes` | 32768 | with the module [jobs](jobs.md), a larger text is stored by a job (`"queued"`) |
| `max_input` | 8192 | 512 to 262144: what one model call may hold |

## Who may call

`put`, `remove` and every read use the tenant of the caller; without one the
answer is 403. All users of a tenant see all its documents, so keep `upload`
behind an `allow=`. A `@rag` route needs a signed-in caller; `allow=` adds a
permission. An agent can search too: `tools=["rag:manuals"]`.

## Faults

| Status | `code` | When |
| --- | --- | --- |
| 422 | `E_VALIDATION` | unknown source, empty text, too many chunks, a question too long |
| 403 | `E_FORBIDDEN` | no tenant |
| 409 | `E_CONFLICT` | an older version, or other text under the same version |
| 429, 503, 504 | | the limits and faults of [ai.md](ai.md#faults) |

The start stops when pgvector or the tables are missing, or when `model` or
`dimensions` differ from the stored vectors. The message says what to do.

## Test it without a provider

Point `base_url` and `embedding_base_url` at an HTTP server of your test that
answers `/embeddings` and `/chat/completions`, and `[db]` at a test database.
The database is real: there is no fake of pgvector.

## Limits

- Each embedding call is charged as `[ai] embedding_max_input` (8192) against
  `[ai] tokens`. With the default 32768, after one upload the second question of
  the same minute gets 429. Raise `tokens`.
- A `put` makes one such call for every `embed_batch_bytes` (8000) of text. With
  `tokens = 200000` a text of about 200 KB gets 429; with `jobs` it waits.
- A document is at most 1 MiB and 128 chunks, about 230 KiB with the defaults;
  its name at most 128 bytes. A question of `@rag` has at most 2048 characters.
- Text only: read a PDF or a web page to text yourself.
- `@rag` takes no `rate=`. The model may still be wrong: show the sources.
