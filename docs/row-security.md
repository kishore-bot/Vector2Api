# PostgreSQL row security

Set `row_security = true` on a PostgreSQL database entry. Give the runtime
role ordinary data privileges and use a separate table owner to migrate.

```toml
[db]
kind = "postgres"
name = "app"
user = "app_runtime"
migrate_user = "app_migrate"
row_security = true
```

Run `vector2 migrate` before serving. Review a requested approval with
`vector2 db inspect`. It enables and forces row-level security
on tenant models and installs a restrictive policy for both reading and
writing. The tenant comes from the verified request, and an absent or empty
tenant sees no tenant rows.

Two kinds of tables have no policy, and only the engine's own tenant condition:

- Tables of modules, such as jobs, events and notices. Their workers serve all
  tenants.
- The keys of `@command(once=True)`, because the engine removes the old keys of
  every tenant.

A model without `tenant=True` is open to every tenant, as without this setting.

Startup checks the forced policies and refuses a runtime role that can
bypass row security, owns a managed table or belongs to a role that can
do either. Keep the runtime role outside the migration owner's role memberships.
Keep direct SQL access restricted. A custom PostgreSQL setting is a guard for
application-generated statements, and a role that can run arbitrary SQL can
set it itself.

The PostgreSQL ready hook checks every opted-in entry before a public port
opens. Startup providers and hooks that run before that check cannot use the
protected entry.

Every protected request binds the tenant with a transaction-local setting.
A standalone read sends four SQL statements. The driver pipelines BEGIN and
the tenant binding, then runs the original query and commits. That takes
three trips on a warm connection. Changes inside a transaction reuse the
binding, and a switch to another
tenant within the same transaction is refused. Disabling the option does not
remove a forced policy already installed in PostgreSQL.

Configure read replicas on a different database entry. An entry with row
security checks only the primary, so it refuses replica settings. A migration
that modifies existing rows across tenants needs a separately authorized
maintenance role with PostgreSQL bypass privileges. `vector2 db turn-key` is
refused, because it reads the encrypted fields of every tenant.

[PostgreSQL row security](https://www.postgresql.org/docs/current/ddl-rowsecurity.html)
