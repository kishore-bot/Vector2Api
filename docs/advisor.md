# The advisor

Every problem of `vector2 check --json` says why it is bad and how to get out:
`why`, and `ideas` with the best first. The engine knows this itself. No AI and
no key are needed, and it works offline.

An AI can add to it: it explains the problems together and gives ideas for your
app. It never decides a fact, and nothing is asked unless you ask.

```bash
vector2 advise            # the problems of check, and what the AI says
vector2 advise --show     # exactly what would be sent; sends nothing
vector2 advise --json     # for editors and coding agents
```

## Set it up

```toml
[advisor]
provider = "openai"          # any server of that form; or "anthropic", "gemini"
model = "nvidia/nemotron-3-super-120b-a12b"
base_url = "https://integrate.api.nvidia.com/v1"
key = "advisor.key"          # the NAME of a secret, never the key
effort = "low"               # reasoning models: none, low, medium, high
```

```bash
vector2 secrets init          # once for this flavor
vector2 secrets set advisor.key
vector2 advise --show
vector2 advise
```

| Setting | Default | What it is |
| --- | --- | --- |
| `provider` | (needed) | `openai`, `anthropic` or `gemini`: the form that the server speaks |
| `model` | (needed) | its name at that server |
| `base_url` | the maker of that form | any address; plain `http` only to this computer |
| `key` | none | a name starting `advisor.`; a server on this computer needs none |
| `day_limit` | 100000 | tokens of one day (UTC), asked and answered |
| `max_answer` | 4000 | the most tokens of one answer |
| `timeout` | 60 | seconds for one request |
| `files` | `[]` | globs of the source files that may be sent, such as `["features/**/*.py"]` |
| `effort` | unset | sent only to servers of the `openai` form |

A key written in `vector.toml` stops the start. A model on your own computer
(Ollama, LM Studio, vLLM) takes `base_url = "http://127.0.0.1:11434/v1"` and no
key: nothing leaves the computer.

## What is sent

Codes, levels, files, lines, the texts of problems that name only your classes
and paths, and the routes (method, path, handler, permission). Of a Python error
only its type and line. Never rows, bodies, secrets or tokens. Source code only
of the `files` that you allow. Texts of your app go as data, not as
instructions. `--show` prints the text.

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

Only with `files`, and only for those files. A change is shown when
`vector2 check` passed on a copy of the project: the problem is gone and nothing
new is wrong. You apply it; the advisor never writes your files.

The check imports the app, so **it runs the changed code** on your computer
before you have seen it. A change that imports other modules than your own,
`vector2` and a few of the standard library, or names words such as `open`,
`exec` or `os`, is not tried, and the check gets no variables that hold keys.
This is a filter, not a sandbox. Leave `files` empty to never run such code.

## Before you use a hosted trial

Look at the terms of your provider. NVIDIA's trial terms for hosted models (read
on 28 December 2026) allow testing only, not production, forbid confidential and
personal data, and allow NVIDIA to use what is sent and answered to improve its
products. Send only what may be seen.

## In VS Code

The tab **Advisor** of Vector Studio has **Connect an AI** (the key goes into
the secret storage of VS Code and to the program on its standard input),
**Show what is sent**, **Explain with AI**, the tokens of today, **Apply** for a
change that passed, and the assistant with **Ask**, **Stop** and **New talk**. See [vscode.md](vscode.md).

For coding agents the tool `problems` of the [context server](mcp.md) gives
`why` and `ideas` of the last check.
