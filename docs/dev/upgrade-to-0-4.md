# ⬆️ Version 0.4.0: what is new, and how to upgrade

> [!NOTE]
> 0.4.0 was a **pre-release** of 1.0. Install [1.0](upgrade-to-1-0.md) instead. This page stays for its steps from 0.3.0.

## Install

Take the file for your computer from the [v0.4.0 release page](https://github.com/kishore-bot/Vector2Api/releases/tag/v0.4.0). On Linux with an x86_64 processor:

```sh
python3.15 -m venv venv
source venv/bin/activate
pip install https://github.com/kishore-bot/Vector2Api/releases/download/v0.4.0/vector2api-0.4.0-cp315-cp315-manylinux_2_28_x86_64.whl
vector doctor
```

| Computer | File |
| --- | --- |
| Linux, x86_64 | `vector2api-0.4.0-cp315-cp315-manylinux_2_28_x86_64.whl` |
| Linux, ARM | `vector2api-0.4.0-cp315-cp315-manylinux_2_28_aarch64.whl` |
| Windows, x86_64 | `vector2api-0.4.0-cp315-cp315-win_amd64.whl` (not signed) |
| macOS, Apple chip | `vector2api-0.4.0-cp315-cp315-macosx_11_0_arm64.whl` (the tests do not run there) |
| macOS, Intel | `vector2api-0.4.0-cp315-cp315-macosx_10_12_x86_64.whl` (the tests do not run there) |

For `vector2-server`, add the `vector2_server-0.4.0-...` file of the same page to the command. Both must have the same version.

## What is new

| You want | Read |
| --- | --- |
| All of it in one small app | [Tutorial](tutorial.md) |
| Sign-up, login, API keys, two-step login, passkeys, forgot password | [Login](login.md) |
| Roles, rules on rows, roles that admins add while the app runs | [Roles and rules](access.md) |
| Sums and groups, pages with a total, insert or update, text search, encrypted fields | [Data](data.md#-sums-pages-saves-search-secrets) |
| A row with its children in one query | [Data](data.md#a-row-with-its-children-load) |
| CSV files, signed webhooks of Stripe and GitHub, export and erase of a person, SMS and push | [Integrations](integrations.md) |
| Security headers, the client's address behind a proxy, `Email` and `Url` fields, ETag, health, static files | [Routing and web](routing-and-web.md#-security-headers) |
| Limits for each caller | [Routing and web](routing-and-web.md#-limits) |
| A coding agent that knows your code | [AI and MCP](ai-and-mcp.md) |

An app loads only the parts that it uses. The full list is in the [changelog](https://github.com/kishore-bot/Vector2Api/blob/prod/CHANGELOG.md).

## Upgrade from 0.3.0

Do it in this order, on a copy of the database first.

1. **Change the code** where the table below asks for it.
2. Run `vector check`. It finds most of the mistakes. New warnings, for example about unused packages, do not stop it.
3. Run `vector db generate`, read the migration with `vector db inspect`, then `vector db apply`. New tables appear only for the parts that you use: an app on PostgreSQL that uses none of them has nothing to migrate. On SQLite, repair the old times: [see below](#sqlite-times-of-030).
4. Stop the old job workers before the new version serves requests. An old worker cannot read a job that an API key started. Jobs that wait from 0.3.0 run in the new version.
5. Run your tests, then deploy.

| What changed | What you see | What to do |
| --- | --- | --- |
| `db.sql(...)` needs the class of its rows | `TypeError` | `await db.sql(t"SELECT ...", Total)`. A write without `RETURNING` needs none |
| A failed `db.add` of a row with a reference to a tenant model ends its transaction | The next statement fails after a `Conflict` | Put a write that may fail in `async with db.transaction():` |
| Every answer has security headers | Your page does not open in a frame | `[security] frame_options = "SAMEORIGIN"` |
| Outside dev, `Strict-Transport-Security` for one year | Browsers use only HTTPS for this host, also later | If you are not sure yet, `[security] hsts_seconds = 0` |
| `[metrics] allow` counts now, by default only this machine | A scraper elsewhere is refused | Add its network to `allow`, and your proxy to `[proxy]` |
| `Repo.save_by` exists | A `@repo` class with its own `save_by` hides it | Rename yours |
| The description of a remote MCP tool is checked before each call | A changed one is refused | Review it and pin it again |

### SQLite: times of 0.3.0

0.3.0 stored the times of `now()` fields with milliseconds, 0.4.0 stores microseconds. Old rows can still be read and sorted, but an `==` filter misses them, and `db.page` sorted by such a time, oldest first, shows them twice. Stop the app and run this once for each `now()` field, here `created` in the table `notes`:

```sql
UPDATE notes SET created = substr(created, 1, 23) || '000Z' WHERE length(created) = 24;
```

### Going back

Install 0.3.0 again and put your old code back. `vector run` works with the upgraded database and leaves the new tables alone. `vector dev` and `vector db generate` of 0.3.0 stop when they see tables that your old code does not have, such as those of the login: they would delete them. Drop such tables by hand first, or stay with `vector run`.

Let the 0.4.0 job workers finish first: 0.3.0 cannot read a job that an API key started.

We tried this with an app of 0.3.0 from PyPI on PostgreSQL, in the dev flavor. Jobs that were waiting ran in 0.4.0, and 0.3.0 could read and write the rows again afterwards.
