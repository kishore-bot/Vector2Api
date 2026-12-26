# Modules

The engine is small on purpose: it serves typed handlers and nothing else. A
database, a CSV reader or an AI gateway is a module that you add when you need it.
Each one is compiled already, so you need no Rust.

## Add one

```bash
vector2 install csv --from dist
```

`dist` is a folder with the wheels of the modules. Nothing is published yet, so
`--from` is needed; the command never looks in a public index.

The command does three things: it installs the wheel, adds it to the
dependencies in `pyproject.toml`, and names it in `vector.toml`:

```toml
[modules]
use = ["csv"]
```

It uses `uv`. Without `uv` it falls back to `pip` and says so.

An installed module that is not in `use` is not loaded and costs nothing.

## Take one out

```bash
vector2 remove csv
```

This undoes the three steps. It refuses, and changes nothing, while a file of your
project still imports the module or another module needs it.

## See what there is

`vector2 list` shows what is installed, what you can add and what is not built yet.
`vector2 info csv` shows what one module does, needs and gives.

## Settings of a module

A module reads the section with its own name in `vector.toml`. A wrong key stops
the app before it serves, and `vector2 check` finds it too.

Back to [start.md](start.md).
