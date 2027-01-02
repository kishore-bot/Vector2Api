# File sharing

How to store files and all `[storage]` settings: [storage.md](storage.md).

```toml
[modules]
use = ["local", "files"]

[storage]
kind = "local"
# links need a key: vector2 secrets set storage.signing_key

[files]
quota = 10737418240        # bytes of one tenant
```

FTP is not taken over from version 1: it is old and sends passwords in the open.

## Links over HTTPS

Your code makes a link with `Storage.signed_url` or `Storage.share_link` (the
second needs the `files:share` permission). The module serves it at `/files` and
`/files/share`, so leave `[storage] link_prefix` at `"/files"`.

**A link is public**, as in version 1: its signature is the permission. It names
one file and stops working after its time. Each client may ask 600 times a
minute. One `Range` is served.

A stored file may be a page with a script, so it is sent with `nosniff` and a
sandbox policy, and what a browser cannot show safely is saved as a file. A file
up to `small` bytes is answered from memory. A bigger one is sent in pieces and
takes a seat of `[limits] max_live`; raise it for many big downloads.

## WebDAV

Off until you name its path:

```toml
[files]
dav = "/dav"
```

It does class 1 and 2: `OPTIONS`, `PROPFIND` (depth 0 and 1), `GET` and `HEAD`
with one range, `PUT`, `DELETE`, `MKCOL`, `COPY`, `MOVE`, `LOCK` and `UNLOCK`.
Every request needs a signed-in user, `[files] read` or `[files] write`.

Differences from version 1: `PROPPATCH` is answered with one 403, a folder shows
at most 1000 entries, and a `COPY` or `MOVE` of a file onto a folder, or of a
folder onto a file, is 409: delete the destination first.

- **One worker.** Locks are kept in the memory of one process, so with `dav` set
  the server does not start with `workers` over 1.
- Folders are virtual: a folder is there while a file is in it. A name may hold
  only letters, digits, `_`, `-` and `.`, as in storage.
- A `PUT` is read as it arrives. `[storage] max_size` bounds one file. One
  tenant may send 16 at the same moment; another is refused with 429.
- A `PUT` looks at locks and the quota again before the file is kept, so a
  lock taken while it was sent answers 423. A path may have 512 bytes.
- An `If` header is checked (RFC 4918): when none of its lists is true the
  answer is 412. No entity tag is given out, so a condition on one is never true.
- The folder `_uploads` of unfinished uploads is never shown or changed.
- The `quota` counts all files of the tenant, uploads too. The sum is kept for 5
  seconds, and up to 1000000 files are counted.
- The module never sees the `Authorization` header: the login of the app decides
  who calls. A WebDAV client that can only send a name and a password has not
  been tried.

| Key | Default | Meaning |
| --- | --- | --- |
| `storage` | `""` | The entry of `[storage]` |
| `read`, `write` | `files:read`, `files:write` | The permissions of WebDAV |
| `quota` | 10737418240 | Bytes a tenant may keep |
| `small` | 262144 | Files up to this many bytes are answered from memory |
| `dav` | none | The path of WebDAV |
