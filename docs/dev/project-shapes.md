# 🧱 Project shapes

A project has a **shape**. The shape tells the tools which borders between features apply. It is set in `vector.toml`:

```toml
[shape]
kind = "modular"
```

`vector new --shape` accepts `monolith`, `modular` or `services` (`SHAPES` in `python/vector2/devtools/scaffold/new.py`). The default is `modular`.

| Shape | What it means |
| --- | --- |
| `monolith` | One app, all features in one place. The border rules in `borders.py` are written for the `modular` and `services` layouts. |
| `modular` | One app. A feature is used by others only through its `unit.py` and `schemas.py`. Its other files are private. **Default.** |
| `services` | Each feature runs as its own service, in its own folder under `services/`, with its own `.venv`. Others call it through a generated client in `contracts/`. |

## 🔒 The borders

The check reads the imports of each feature without loading the app (`python/vector2/devtools/checks/borders.py`):

- In `modular` and `services`, another feature may import only `unit` and `schemas` of a feature. Its models, repo, events, jobs and helpers are private.
- In `services`, a feature may not import a feature of another service. It calls it through the generated client.
- Two features that use each other form a cycle. The startup check refuses it.

Check the borders:

```sh
vector explain app.py --borders
```

## ✂️ Moving a feature

These commands **plan** a move and write nothing:

```sh
vector split orders      # plan moving the feature "orders" into its own service
vector join orders       # plan moving a service back into the monolith
```

> [!WARNING]
> `vector split` and `vector join` only print a plan in this version. Review it, then make the change by hand.

## 🧩 Adding features

```sh
vector g unit orders     # or: vector generate unit orders
```

This writes `features/orders/` with `__init__.py`, `models.py`, `schemas.py` and `unit.py`. It needs a `features/` folder in the current directory.

## 🪶 Only what you use

A small app stays small. The database, jobs, events, files, storage, mail and every add-on load only when your code imports something of them. Nothing needs to be turned off.

- `vector add NAME` adds a part with its package and its settings, `vector remove NAME` takes it out again.
- Import a part where you use it: `from vector2 import Db` loads the database, and an app without it does not.

## Warnings

`vector check` and `vector build --native` read your code and warn, with file and line. A warning does not stop anything.

| Warning | What to do |
| --- | --- |
| Files import each other | Move what they share into a file of its own, or write `lazy import` for one of them |
| `shared/` imports a feature | Move the code into the feature. Features build on `shared/`, not the other way round |
| A feature imports a private file of another | Use its `unit` or `schemas` |
| A package that nothing imports | Remove it. If you need it anyway, such as a driver, write `# keep` on its line in `pyproject.toml` |
| A package that is not in `pyproject.toml` | Add it to `[project] dependencies` |
| An add-on that nothing uses | `vector remove NAME` |

An import inside a function, behind `TYPE_CHECKING` or with `lazy` runs later, so it makes no circle.

## 📁 Folder rule

Keep one folder per feature. Do not put loose files in the project root except `app.py`, `vector.toml` and the usual project files.

```text
features/
  orders/
    models.py     # Model classes: tables
    schemas.py    # request and answer types
    unit.py       # @unit class: routes
    repo.py       # only when you need your own queries (@repo)
```
