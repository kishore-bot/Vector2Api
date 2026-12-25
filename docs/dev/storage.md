# 📦 Storage

`Storage` keeps files for you. Pick where they go with `[storage] provider`: the local disk, or an object store. Your code always uses the same `Storage` API.

## ⚙️ Configuration

```toml
[storage]
provider = "local"            # or "s3", "gcs", "azure"
path = ".vector/files"        # local folder, inside the project
max_size = 52428800           # 50 MiB per file (hard cap 10 GiB)
max_link_seconds = 3600
```

| Key | Meaning |
| --- | --- |
| `provider` | `local` (default), `s3`, `gcs` or `azure`. |
| `path` | Local folder, relative to the project. No `..`, no absolute path. |
| `max_size` | Largest file in bytes. |
| `max_link_seconds` | Longest lifetime of a signed or share link. |
| `link_prefix` | Address that signed links start with. **No route serves it yet.** |
| `bucket` | Bucket (S3, GCS) or container (Azure). Cloud providers only. |
| `prefix` | A folder every file starts with inside the bucket. |
| `endpoint` | Custom address (MinIO, R2, Azure account). Plain `http` is for dev only. |
| `region` | S3 region. |
| `project` | GCS project ID. |

Secrets come from the vault, not from `vector.toml`:

```sh
vector secrets set storage.signing_key   # signs links
vector secrets set storage.access_key    # S3, with storage.secret_key
vector secrets set storage.secret_key
vector secrets set storage.credential    # Azure key or SAS, or GCS service account JSON
```

Leave the credentials out to use the platform identity (IAM role, workload identity, managed identity).

## 📦 Install the cloud SDK

Cloud providers are optional. Install the extra for the provider you use:

```sh
uv sync --extra s3        # boto3
uv sync --extra gcs       # google-cloud-storage
uv sync --extra azure     # azure-storage-blob and azure-identity
```

The SDK is imported only when `[storage]` names that provider.

## 🧰 The Storage API

`Storage` (`python/vector2/storage/api.py`) gets its settings from the app. Units ask for it by type.

```python
from vector2 import FileRef, Storage


async def save_invoice(storage: Storage, number: str, pdf: bytes) -> FileRef:
    return await storage.put(f"invoices/{number}.pdf", pdf)


async def read_invoice(storage: Storage, ref: FileRef) -> bytes:
    return await storage.get(ref)
```

| Method | Meaning |
| --- | --- |
| `put(path, data)` | Store bytes or a stream. Returns a `FileRef`. |
| `get(ref)` | Read all bytes. |
| `open(ref)` | Read in chunks (async iterator). |
| `exists(ref)`, `size(ref)` | Check or measure. |
| `delete(ref)` | Remove. |
| `list_files(folder="")` | List `FileRef` values. |
| `signed_url(ref, expires="10m")` | A link that works until it expires. |
| `share_link(ref, caller, expires="10m")` | A read-only share link. |
| `open_link(link)`, `open_share(link)` | Read a file from a link. |

Paths are checked (`python/vector2/storage/paths.py`). Each tenant gets its own folder.

## 👥 Share links

`share_link` makes a read-only link that expires. It is signed with the storage signing key.

> [!NOTE]
> Only the `read` permission exists. A write share is not built yet.

## 📊 Quotas

`files.quota_bytes` (default 10 GiB) is the total a tenant may keep. The quota is checked on each write (`vector2.files.quota`). This holds for one process only.

```toml
[files]
quota_bytes = 10737418240
webdav_prefix = "/dav"
upload_max_bytes = 52428800
uploads_per_tenant = 16
upload_ttl_seconds = 86400
```

## ⬆️ Resumable uploads (tus)

`vector2.files.resumable` follows tus 1.0.0 core. The file path goes in a `Vector-Path` header.

> [!WARNING]
> The checksum, expiration and concatenation extensions of tus are **not built**. Keep `upload_max_bytes` at or below `storage.max_size`.

## 🗂️ WebDAV

`vector2.files.webdav` is a class 1 WebDAV dispatcher (RFC 4918) over `Storage`. You call it with `handle(storage, caller, DavRequest(...), quotas=...)`.

> [!WARNING]
> The engine routes only GET, POST, PUT, PATCH and DELETE. PROPFIND, MKCOL, MOVE, COPY and OPTIONS cannot be routes yet. A route that needs them must call `handle` itself. Treat WebDAV as **partial**.

## 📡 FTP, FTPS, SFTP and SMB

- **FTP and FTPS** (`[ftp]`, `vector2.files.ftp`) is a **client** only, built on `ftplib`. It is off unless `enabled = true`. Plain FTP needs `allow_plain = true`. There is no FTP server.
- **SFTP and SMB** bridges (`vector2.files.bridges`) pull a remote file into `Storage`, or push a stored file out: `sftp_pull`, `sftp_push`, `smb_pull`, `smb_push`. They need a `known_hosts` file for SFTP; `asyncssh` and `smbprotocol` are imported only when used.

A host that has a private, loopback or link-local address is refused (`E_OUTBOUND`). For a server of your own network, say so in the call:

```python
await sftp_pull(storage, quotas, caller, host="sftp.internal", username="app", password=password,
                known_hosts="known_hosts", remote_root="/out", remote="report.csv", path="in/report.csv",
                allow_private=True)
```

The same argument is on `sftp_push`, `smb_pull`, `smb_push` and `ftp.connect`, `ftp.pull`, `ftp.push`. With it, the name is used as given. Without it, the connection goes to the address that was checked. TLS (FTPS) and the SFTP host key are still checked against the name, so SFTP needs `asyncssh` with `host_key_alias`, and a host alias of `~/.ssh/config` needs `allow_private=True`. For SMB, `share_root` starts with `\\` and the same name as `server`, and the sign-in uses NTLM, not Kerberos. SMB DFS referrals to other servers are not checked.

```toml
[ftp]
enabled = true
tls = true
port = 21
root = "/"
timeout = 30.0
```

> [!NOTE]
> A file path that a bridge or FTP client gets from outside must stay inside its root. The code refuses `..` and absolute paths.
