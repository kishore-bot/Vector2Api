# Coding agents

Let Claude Code, Codex, Cursor, Copilot or Antigravity write in your app, by the rules
of Vector2API and with your project in view:

```sh
vector2 install context guard
vector2 connect codex          # or claude, cursor, copilot, antigravity
```

```
  + .codex/config.toml
  + .codex/hooks.json
  + .agents/skills/vector2/SKILL.md
  + AGENTS.md
  + .git/hooks/pre-commit
Write these files? [y/N] y
  ok  the MCP server answers (11 tools)

Now you: open Codex here, trust the project, type /hooks and allow the hooks of vector2.
Then commit these files.
```

The last step is yours: no program can switch hooks on for you. The files start
`vector2` with [uv](https://docs.astral.sh/uv/), so they hold no path of your computer
and work for everybody who has the project. A JSON file that is there already is not
changed: the lines to add are shown.

## What the agent gets

| Tool | Gives |
| --- | --- |
| `find`, `map`, `who_uses` | what the project has, with file and line |
| `guide` | how this version does it, from these pages, with tested examples |
| `rules`, `check` | the rules, and what its change breaks |
| `finish` | is it done? The guard, `vector2 check` and the tests of what changed |
| `problems`, `advise`, `decisions`, `decide` | the last check, the [advisor](advisor.md), the notes of the project |

`finish` and `advise` import the app, so its code runs. The other tools only read files.

## What is checked

Before a command, after a change, when the agent wants to stop, and at every commit.
`vector2 guard rules` lists all rules. Some of them:

| Level | Such as |
| --- | --- |
| `refuse`: the agent must repair it | a password in the code, SQL put together from parts, `eval`, `pickle.loads`, a shell, `except Exception: pass`, `time.sleep` in an `async def`, `@query(**words)`, an import of the inside of another feature |
| `ask`: a person must allow it | `public=True`, a lost `allow=` or guard, a higher limit, a new package, a path or an address from the client, a dict that all requests share, a weaker test |
| `tell` | a function over 60 lines, a file over 400 |

Only what a change adds counts, so an old project is not asked about its past.

What stands under `ask` you allow yourself, in your own terminal, once and for exactly
this change:

```sh
git add -A
vector2 guard grant
git commit
```

## What it cannot do

It finds known patterns. A wrong rule of your business it does not see, and neither does
it see a client or a path that goes through another function first. An agent with a free
shell can skip the hooks or change Git. It stops mistakes, not an attacker: read the
change before you commit.

On Windows the private notes of the guard lie in your user folder. Who else may read
there is not looked at.
