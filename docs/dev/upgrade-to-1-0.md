# ⬆️ Upgrade to 1.0

1.0.0 has the features of 0.4.0, stricter defaults, and a promise: [what stays the same in 1.x](stability.md).

```bash
pip install --upgrade vector2api
vector doctor
```

`vector2-server` must have the same version: `pip install --upgrade "vector2api[native]"`. The files are also on the [release page](https://github.com/kishore-bot/Vector2Api/releases/tag/v1.0.0).

From 0.3.0, do the steps of [version 0.4.0](upgrade-to-0-4.md#upgrade-from-030) first, then the ones here. You can do both at once and go straight to 1.0.0.

## The steps

Try them on a copy of the database first.

1. Look through the table below and change what you use.
2. Run `vector check`.
3. Using payments or the audit log? Do [the step for their tables](#tables-of-payments-and-the-audit-log).
4. Run `vector db generate`, read the plan with `vector db inspect`, then `vector db apply`.
5. Run your tests, then deploy.

| What changed | What you see | What to do |
| --- | --- | --- |
| `[session]`: a request that writes and has the session cookie needs an `Origin` of your website | 403 for a script that sends the cookie. Browsers send `Origin` by themselves | Send `Origin`, or list the website in `[cors] origins`. See [sessions](routing-and-web.md#-sessions) |
| The tables of payments and the audit log belong to `vector db` | `schema drift` | [See below](#tables-of-payments-and-the-audit-log) |
| `payment_receipts` has two more columns | Paid calls fail, and nothing is charged | [The payment steps](payments.md#-upgrade-a-payment_receipts-table) |
| An AP2 mandate pays once | 402 for the second payment | Give each mandate its own `jti` |
| The facilitator URL is `https` | An error at the start | Use `https`. Plain `http` is for `localhost` only |
| SFTP, SMB and FTP refuse a server with a private address | `E_OUTBOUND` | `allow_private=True` for a server of your own network |
| One address may call a `@webhook` route 100 times a second | 429 | Set `rate=` on the mark, and `[proxy]` when you are behind one |
| Receipts of webhooks are removed after 30 days | Fewer rows in `webhook_receipts` | `keep_days` of the sender sets another time |
| HTTP/3 takes at most 256 connections from one address, as TCP does | A proxy or a load test is refused | Name the proxy in `[proxy] trusted`, or set `Limits(tcp_connections_per_address=...)` |
| `--approve-action` of `vector mcp` and `vector guard task` is gone | An error with the new command | [Approve at a terminal](ai-and-mcp.md#how-an-approval-works) with `vector guard grant`. Run `vector agent setup` again if your MCP settings have the flag |
| App operations that write, called by a coding agent, pass the Guard | A write is refused while a check of the project fails | The answer names the rule. Fix it, then try again |
| `.vector/` must be a real folder of yours | An error that says it is a link | Make it a folder of the project |

## Tables of payments and the audit log

Until now you made `audit_rows` and `payment_receipts` by hand, for example with `db.create_tables(...)`. Now `vector db` makes them, for an app that uses `vector2.data.audit` or `vector2.payments`. It does not know a table that it did not make, so it stops with `schema drift` and changes nothing.

Stop the app and make a backup. Then put the rows aside. The payment table has [its own steps](payments.md#-upgrade-a-payment_receipts-table). For the audit log:

```sql
CREATE TABLE audit_rows_keep AS SELECT * FROM audit_rows;
DROP TABLE audit_rows;
```

Let `vector db` make the table:

```sh
vector db generate
vector db apply
```

Put the rows back:

<!-- restore-audit -->
```sql
INSERT INTO audit_rows (tenant, seq, at, actor, action, target, detail, prev, digest)
SELECT tenant, seq, at, actor, action, target, detail, prev, digest FROM audit_rows_keep ORDER BY id;
DROP TABLE audit_rows_keep;
```

The chain of digests stays whole: `audit.verify(db, tenant)` still gives `None`. On every other database, do the first and the last step the same way, and approve the plan of `vector db inspect` for the step between.
