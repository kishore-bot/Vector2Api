# 🧷 What stays the same in 1.x

From version 1.0.0 on, Vector2API follows [semantic versioning](https://semver.org). An app that works with 1.0 keeps working with every later 1.x.

| Version | What it may change |
| --- | --- |
| 1.0.**1** | Fixes only |
| 1.**1**.0 | New features. Something old may be marked as deprecated, and still works |
| **2**.0.0 | Something old may go, and the upgrade page says how to change your code |

Something that is deprecated keeps working for at least one minor version, and says so in the log.

## Names you can build on

Import a name from the shortest place: `from vector2 import App, query, unit`. These modules are public, with every name that the guides show:

| Module | What it has |
| --- | --- |
| `vector2` | Apps, units, routes, models, `Db`, `Select`, roles, events, jobs, flows, errors |
| `vector2.testing` | `TestApp`, scenarios, `Fake`, `Real` |
| `vector2.login` | Sign-up, sessions, API keys, two-step login, passkeys, password reset |
| `vector2.login.stored` | The tables of the login |
| `vector2.data` | `audit` |
| `vector2.data.group` | Sums and groups |
| `vector2.web.health` | Health routes |
| `vector2.web.static` | Static files |
| `vector2.background` | Batch work |
| `vector2.background.sagas` | Steps that can be undone |
| `vector2.background.webhooks_out` | Outgoing webhooks |
| `vector2.csvfile` | CSV in and out |
| `vector2.events` | CloudEvents |
| `vector2.notify` | SMS and push |
| `vector2.userdata` | Export and erase of a person |
| `vector2.webhooks` | Incoming webhooks |
| `vector2.ai.connect` | Calls to other agents |
| `vector2.ai.knowledge` | Answers from your documents (RAG and CAG) |

The add-on modules that a guide names by their path, such as `vector2.files.webdav`, `vector2.mail` or `vector2.ai.gateway`, keep their names too.

A test imports every name that the guides and samples use, so a page cannot show something that is gone.

These are stable too: the commands and exit codes in [CLI](cli.md), the settings in [Config](config.md), the error codes in answers such as `E_NOT_FOUND`, and the tables of the add-ons. A new version brings the migration when a table changes.

## Experimental

These parts work and are tested, but not yet against enough real partners. They may change in a minor version, and the changelog says so:

| Module | What it has |
| --- | --- |
| `vector2.payments` | Paid routes: x402 and AP2 |
| `vector2.protocols` | A2A, AG-UI, UTCP, NLWeb and other agent protocols |
| `vector2.mqtt` | MQTT 5 |
| `vector2.ogc` | OGC API Features |

## What can change at any time

- Every other module, such as `vector2.core`, `vector2.runtime` and `vector2.cli`, and every name that starts with `_`.
- The Rust crates and `vector2._native`.
- The text of messages and log lines, and the output of `vector explain` and `vector doctor`.
- Speed and memory use. We measure them for each release: see [Performance](performance.md).
