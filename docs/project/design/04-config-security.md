# 04. Config and security: `vector.toml` and the three flavors

## What is built

| Feature | Status |
| --- | --- |
| Typed settings from `vector.toml` with `@settings` classes | Built (P15) |
| Three flavors: `dev`, `uat`, `release` | Built (P15) |
| Encrypted secrets in `secrets.toml`, one key per flavor in `.vector/keys/`, server key from `VECTOR_KEY_FILE` | Built (P16) |
| `Secret` type, hidden in logs, errors and tracebacks | Built (P16) |
| No `.env` files | Built (decision) |
| Security scanner (`vector security`), including hardcoded credentials | Built (P26) |
| OIDC and JWT, permissions, tenants | Built (P24, P25) |

```toml
# vector.toml
[app]
name = "shop"

[db]
pool = 20

[uat.db]
pool = 10

[release.db]
pool = 50
replica = true
```

## New after Linux

### Secret backends

The app code stays the same (`password: Secret`). Only `vector.toml` says where the value comes from.

| Backend | Use |
| --- | --- |
| `local` | Encrypted `secrets.toml` (today's default) |
| `vault` | HashiCorp Vault or OpenBao |
| `aws-kms`, `aws-secrets` | AWS |
| `gcp-kms`, `gcp-secrets` | Google Cloud |
| `azure-keyvault` | Azure |

```toml
[release.secrets]
backend = "gcp-secrets"
project = "shop-prod"
```

### Stricter rules per flavor

| Rule | dev | uat | release |
| --- | --- | --- | --- |
| Debug pages and detailed errors | Allowed | Refused | Refused |
| Plain HTTP | Allowed on localhost | Refused | Refused |
| Self-signed certificates | Allowed | Allowed with a warning | Refused |
| Weak or old keys | Warning | Refused | Refused |
| `unscoped()` and raw SQL | Allowed, logged | Logged | Needs an admin role, logged |
| Public operations | Allowed | Listed at startup | Must be in an approved list |

A release start fails with a clear message when one rule is broken. It never starts in a weaker mode.

### Other ideas

- **Key rotation:** `vector secrets rotate --flavor release` re-encrypts with a new key and keeps the old one for reading until a set date.
- **`vector config explain`:** shows every value, its flavor, and where it came from (file, secret backend, default). Secret values are never shown.
- **Config check in CI:** `vector config check --flavor release` runs the release rules without starting the app.
- **Signed config:** the release config can be signed, so a changed file on the server is refused.
