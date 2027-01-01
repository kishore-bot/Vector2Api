# The advisor

Every problem of `vector2 check --json` says why it is bad and how to get out:
`why`, and `ideas` with the best first. The engine knows this itself. No AI and
no key are needed, and it works offline.

An AI can add to it: it explains the problems together and gives ideas for your
app. It never decides a fact, and nothing is asked unless you ask. Take the built-in
one, or [an AI of your own](#an-ai-of-your-own).

```bash
vector2 advise            # the problems of check, and what the AI says
vector2 advise --show     # exactly what would be sent; sends nothing
vector2 advise --json     # for editors and coding agents
```

## Vector2 AI: built in, no key

> Not open yet. Until it is, `vector2 advise` says that no AI is set up, and an
> [AI of your own](#an-ai-of-your-own) works.

An AI that knows the guides of Vector2API and sees the problems and routes of your app.
Free, with a limit for each day.

```bash
vector2 advise --show     # what would be sent; sends nothing
vector2 advise --allow    # yes, for this app on this computer
vector2 advise            # the problems, explained for your app
vector2 advise --ask "how do I let only admins delete an order?"
vector2 advise --forbid   # take the yes back
```

- **It waits for your yes.** Without it nothing is sent. The yes is kept in `.vector/`,
  not in `vector.toml`, so nobody says it for somebody else.
- **What goes out:** the problems of `check`, your routes (path, handler, permission) and
  your questions, to our server, which asks Google Gemini. Never source code, rows, bodies,
  secrets or keys. [PRIVACY.md](../PRIVACY.md) has the whole list.
- **The limit of the day** is shared by everybody. When it is used up, or without a
  network, the words of the engine stay, and an AI of your own goes on.
- **It proposes no change of a file**, because it sees none. For that use an AI of your own.
- **Off for everybody who works on the app:** `provider = "off"` in `[advisor]`.
- Never in the flavor `release`, and never in a served app.

### For your coding agent

```bash
vector2 install context
```

`vector2 context` is an MCP server over standard input and output for Claude Code, Cursor
and others. Its tool `advise` asks the AI that you allowed, or your own one, and brings
back causes and ideas for this app; `problems` gives the words of the engine without an
AI. An agent cannot say the yes: it is told to ask you. `advise` imports the app, as
`vector2 check` does; the other tools never run it.

## An AI of your own

In VS Code: Vector Studio, tab **Advisor**, **Connect an AI**. Choose Google Gemini,
NVIDIA Nemotron, Anthropic Claude, OpenAI or a model on this computer, take the model it
names or type another one, and paste the key. It writes `[advisor]` and keeps the key in
the secret storage of VS Code. A key of another maker is removed first.

VS Code keeps the key together with the address it is for. When `base_url` or
`provider` in `vector.toml` changes that address, for example by a `git pull`, nothing
is sent and you are told the new host. Connect again if you trust it. A key stored by
an older version has no address: connect once more. This holds for the key in VS Code,
not for one stored with `vector2 secrets set`.

A key stored with `vector2 secrets set` goes only to an address that was allowed on
this computer, kept in `.vector/advisor/`. The first time, and when `base_url`
differs, for example after a `git pull`, `vector2 advise` in a terminal names the
address and asks; without a terminal nothing is sent.

By hand, in `vector.toml`:

```toml
[advisor]
provider = "openai"          # any server of that form; or "anthropic", "gemini"
model = "nvidia/nemotron-3.5-lightning-30b-a3b"
base_url = "https://integrate.api.nvidia.com/v1"
key = "advisor.key"          # the NAME of a secret, never the key
effort = "low"               # reasoning models: none, low, medium, high
```

Google Gemini, with a key from [Google AI Studio](https://aistudio.google.com/apikey):

```toml
[advisor]
provider = "gemini"
model = "gemini-3.8-flash"
key = "advisor.key"
effort = "low"
```

```bash
vector2 secrets init          # once for this flavor
vector2 secrets set advisor.key
vector2 advise --show
vector2 advise
```

| Setting | Default | What it is |
| --- | --- | --- |
| `provider` | `vector2` | `openai`, `anthropic` or `gemini`: the form that the server speaks. `vector2`: the built-in one, with only `day_limit` and `timeout`. `off`: none |
| `model` | (needed) | its name at that server |
| `base_url` | the maker of that form | any address; plain `http` only to this computer |
| `key` | none | a name starting `advisor.`; a server on this computer needs none |
| `day_limit` | 100000 | tokens of one day (UTC), asked and answered |
| `max_answer` | 4000 | the most tokens of one answer |
| `timeout` | 60 | seconds for one request |
| `files` | `[]` | globs of the source files that may be sent, such as `["features/**/*.py"]` |
| `effort` | unset | how hard the model thinks: `none`, `low`, `medium` or `high`. For Gemini and servers of the `openai` form; Gemini 3.8 Flash begins at `low`. What it thinks counts in `max_answer` |

A key written in `vector.toml` stops the start. A model on your own computer
(Ollama, LM Studio, vLLM) takes `base_url = "http://127.0.0.1:11434/v1"` and no
key: nothing leaves the computer.

## What is sent to an AI of your own

Codes, levels, files, lines, the texts of problems that name only your classes
and paths, and the routes (method, path, handler, permission). Of a Python error
only its type and line. Never rows, bodies, secrets or tokens. Source code only
of the `files` that you allow. Texts of your app go as data, not as
instructions. `--show` prints the text.

Before a text goes, secrets are taken out of it: the values of your vault, private
keys, passwords in addresses, long random words, and what stands behind a name such
as `password`, `token`, `api_key`, `authorization`, `cookie` or `dsn`. In Python code
a name, a type or a number stays. This finds secrets by their look and their name, so
it can miss one: keep secrets in the vault, and look with `--show`.

The same question is answered from `.vector/advisor/`. A question that could
pass `day_limit` is not sent. In the flavor `release` the advisor refuses, and
a served app never loads it.

## The assistant

A talk about your app, in Vector Studio (the column beside the suggestions) or
in a terminal:

```bash
vector2 advise --ask "which routes are open to everybody?"
vector2 advise --ask "how do I fix problem 1?" --show
```

It uses the same settings, limit and rules as above, and streams the answer when
the server can. It cannot run, write or change anything. Its words are shown as
text; nothing in them becomes a link. In Studio a talk keeps the last 20
messages, in memory only, and **Stop** ends an answer (what it might have cost
stays counted).

## Proposed changes

Only with `files`, and only for those files. A change that fits (a sent file,
one clear place, no import of other modules and no words such as `open`, `exec`
or `os`) is shown as a diff: **not checked yet, read it first**. Nothing of it
runs and nothing is written.

The check imports the app, so **checking a change runs its code**. That happens
only when you ask, after you have read it:

```bash
vector2 advise --check 1    # change 1 of the last answer, in a copy; applies nothing
```

In Studio the button **Check and apply** does the same in a copy, and applies the
change only when the problem is gone and nothing new is wrong. The copy gets no
variables that hold keys, but it is not a sandbox. In `--json` a change has
`checked: false` until then.

## Before you use a hosted trial

Look at the terms of your provider. NVIDIA's trial terms for hosted models (read
on 28 December 2026) allow testing only, not production, forbid confidential and
personal data, and allow NVIDIA to use what is sent and answered to improve its
products. In the free tier of Gemini (terms read on 29 December 2026) Google uses what is
sent and answered to improve its products, and people may read it; with billing switched on
it does not. Send only what may be seen.

## In VS Code

The tab **Advisor** of Vector Studio has **Connect an AI** (a list of makers; the key goes into
the secret storage of VS Code and to the program on its standard input),
**Allow Vector2 AI**, **Show what is sent**, **Explain with AI**, the tokens of today, **Check and apply** for a
proposed change, and the assistant with **Ask**, **Stop** and **New talk**. See [vscode.md](vscode.md).

For coding agents: [above](#for-your-coding-agent).
