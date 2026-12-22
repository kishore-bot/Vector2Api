# 🧱 Project shapes

A project has a **shape**. The shape tells the tools which borders between features apply. It is set in `vector.toml`:

```toml
[shape]
kind = "modular"
```

`vector new --shape` accepts `monolith`, `modular` or `services` (`SHAPES` in `python/vector2/cli/new.py`). The default is `modular`.

| Shape | What it means |
| --- | --- |
| `monolith` | One app, all features in one place. The border rules in `borders.py` are written for the `modular` and `services` layouts. |
| `modular` | One app. A feature is used by others only through its `unit.py` and `schemas.py`. Its other files are private. **Default.** |
| `services` | Each feature runs as its own service, in its own folder under `services/`, with its own `.venv`. Others call it through a generated client in `contracts/`. |

## 🔒 The borders

The check reads the imports of each feature without loading the app (`python/vector2/cli/borders.py`):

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
