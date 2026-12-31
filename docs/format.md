# vector2 format

One command that lays out Python and removes what is certainly unused. It runs
no code of your app. It is a module: `vector2 install format`.

```bash
vector2 format                    # every .py file below this folder
vector2 format features/orders    # files or folders
vector2 format --check            # writes nothing; exit 1 if a file would change
vector2 format --diff             # writes nothing; shows the change
vector2 format --stdin unit.py    # text in, new text out (for editors)
vector2 format --check --json     # one line, as `vector2 check --json`
```

| Exit code | Meaning |
| --- | --- |
| 0 | fine |
| 1 | `--check` found a file that would change |
| 2 | a file was left as it is, or the command could not run |

`--json` without `--check` formats the files and answers in JSON. With `--stdin`,
`--json` and `--check` write no text. When a text of `--stdin` is refused,
standard output is empty: keep the old text.

## What it changes

- the layout;
- the order of imports: `__future__`, standard, others, `vector2`, your own;
- unused imports, and the same import twice in one run of imports;
- a `pass` that does nothing, and the `f` of an f-string without a value.

## What it only says

Unused variables, code that is never reached, a unit or service that nobody
asks for, a private method that nobody calls, a handler without a type, and
`dict` where a class belongs. With `--json` a `fix` has the edits where removing
is clearly right. The command never applies them.

## It does not change the meaning

After each step the syntax tree is compared with the one before. Only imports
that were removed or moved, `pass` and empty f-strings may differ. Every comment
must still be there. If not, or if a second run would change the text again, the
file is not written and is named. A file is written as a new file that is then
renamed, only if nobody changed it in the meantime.

A file is also left as it is when it cannot be parsed, is not UTF-8, is a link,
is read only or is longer than 8 MB.

## When an unused import stays

In doubt it stays, and the command says why:

- in `__init__.py`, `api.py` and `conftest.py`: they give names on;
- `import x` of a module that is not part of Python: it may do something;
- your own module, or `from package import x`, that no other file imports: it
  might never run. A script does not count: a file in `scripts/`, `tools/`,
  `bin/`, `examples/` or `benchmarks/`, one with a `__main__` block, or one at
  the top that nothing imports (`app.py`, `main.py`, `asgi.py` and `wsgi.py`
  always count);
- imports that are not of Python in `app.py`, `main.py`, `asgi.py`, `wsgi.py`
  and files at the top of the app: a server may be started as `file:name`. A file
  with another name that you start this way needs `# vector2: keep`;
- the name is written elsewhere (annotations in texts, `__all__`,
  `TYPE_CHECKING`, an injected type), or another file takes it from here;
- inside `try`, `from __future__`, `import x as x`, a double name;
- a comment on its line, or `# vector2: keep` or `# noqa` on the line above;
- some Python file of the project cannot be read or parsed: then none goes.

When one name of `from x import a, b` must stay, the others of that line can
stay with it.

Imports are not sorted in a file where the order may matter: `__init__.py`,
`import *`, two imports of one name, or an import that nothing reads.
`# isort: skip`, `# isort: skip_file` and `# fmt: off` are obeyed.

## Which files

Files that Git ignores, folders that start with a dot, virtual environments,
`node_modules` and made files (`_pb2.py`, or `@generated`, `DO NOT EDIT` or
`Made by ...` in a comment of the first five lines) are not changed. Without Git,
`.gitignore` is not read. The app is the nearest folder above with `vector.toml`,
else with `pyproject.toml` or `.git`. All of it is read, also for one file.

## Settings

`vector.format.toml`, next to `vector.toml`. It is a file of its own, because the
engine refuses a section of `vector.toml` that the app does not read.

```toml
[format]
line = 100          # 40 to 320
quotes = "double"   # "double", "single" or "keep"
```

## Ruff

Parsing, rules and layout come from the crates of
[Ruff](https://github.com/astral-sh/ruff) (MIT license, published by Astral).
They do not promise a stable interface, so the versions are pinned.
