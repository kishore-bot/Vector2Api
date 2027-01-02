# Storage: files of your app

`Storage` keeps files on this computer (`local`) or with a provider (`s3`,
`gcs`, `azure`). Each tenant has a folder of its own, and your code never names
it. See also: files as [answers](files_out.md#download), [forms](forms.md) that
bring files, [uploads](uploads.md) that go on after a cut, and
[links and WebDAV](files.md).

```toml
[server]
http_tcp = true
[modules]
use = ["local", "files"]      # files serves the links of local storage
[storage]
kind = "local"
max_size = 5242880
```

```python
from dataclasses import dataclass
from typing import Annotated

from vector2 import App, Caller, Download, Form, MaxSize, Upload, command, query, unit
from vector2.storage import FileRef, Storage


@dataclass
class NewNote:
    name: str
    file: Annotated[Upload, MaxSize("1 MB")]


@unit
class Notes:
    files: Storage

    @command(allow="notes")
    async def add(self, new: Annotated[NewNote, Form()]) -> str:
        ref = await new.file.save(self.files, f"notes/{new.name}")
        return ref.path

    @query(allow="notes")
    async def names(self) -> list[str]:
        return [one.path for one in await self.files.list_files("notes")]

    @query(path="/{name}", allow="notes")
    async def get(self, name: str) -> Download:
        return Download(FileRef(f"notes/{name}"), storage=self.files)

    @query(allow="notes")
    async def link(self, name: str) -> str:
        return await self.files.signed_url(FileRef(f"notes/{name}"), expires="10m")


app = App(Notes, tokens={
    "ann-token": Caller("shop", "ann", ("notes",)),
    "eve-token": Caller("other", "eve", ("notes",)),
})
```

A link is signed with a key of 32 bytes or more. Store it once, encrypted:

```sh
vector2 secrets init --flavor dev
openssl rand -hex 32 | vector2 secrets set storage.signing_key --flavor dev
```

Then `vector2 dev` (`local` needs Linux or another Unix; `tokens=` is for `dev`):

```sh
AUTH='authorization: Bearer ann-token'
printf 'milk\n' > note.txt
curl -sk https://127.0.0.1:8443/notes/add -H "$AUTH" -F name=a.txt -F file=@note.txt; echo
curl -sk https://127.0.0.1:8443/notes/names -H "$AUTH"; echo
curl -sk https://127.0.0.1:8443/notes/a.txt -H "$AUTH"
LINK=$(curl -sk "https://127.0.0.1:8443/notes/link?name=a.txt" -H "$AUTH" | tr -d '"')
curl -sk "https://127.0.0.1:8443$LINK"
```

It prints `"notes/a.txt"`, `["notes/a.txt"]` and twice `milk`. The last call has
no token: the link is the permission.

## `Storage`

`put(path, data)` (bytes or pieces), `get(ref)`, `open(ref, start=, end=)`,
`exists`, `size`, `info`, `delete`, `list_files(folder)`, `signed_url(ref,
expires)`, `share_link(ref, expires)`, `open_link(link)`. A path is at most 512
bytes of names with `/`; a name is at most 128 letters, digits, `_`, `-`, `.`,
and does not start or end with `.`. A second entry is `[storage.NAME]`, used as
`Storage("NAME")`.

## Settings

| `[storage]` | Default | Limit and meaning |
| --- | --- | --- |
| `kind` | required | `local`, `s3`, `gcs` or `azure`; name the module in `use` |
| `max_size` | 52428800 | one file, up to 10737418240 bytes |
| `max_link_seconds` | 3600 | longest link, 1 to 604800 |
| `link_prefix` | `/files` | where links point; `files` needs `/files` |
| `signing_key` | secret `storage.signing_key` | 32 bytes or more, for links |
| `path` | `.vector/files` | `local`: a folder inside the project |
| `bucket` | required | cloud: bucket or container |
| `prefix`, `endpoint`, `region` | none | cloud: folder in the bucket; HTTPS (HTTP in `dev`), needed for `azure`; `region` for `s3` |
| `access_key`, `secret_key` | none, secret `storage.secret_key` | `s3`: needed |
| `credential`, `project` | secret `storage.credential`, none | `gcs` and `azure` |
| `upload_memory` | 268435456 | cloud: 16777216 to 4294967296 bytes |

`vector2 secrets set storage.secret_key --flavor release` stores a secret; of
`[storage.NAME]` it is `storage.NAME.secret_key`. A secret written in
`vector.toml` stops the start.

A cloud provider signs its own `signed_url` (`azure` with an account key); then
`files` and `signing_key` are not needed for it.

## Who may read and write

Every call but `open_link` uses the tenant of the request; without one it is
403. Another tenant does not find the file (404). Within a tenant, **which user
may read which file is your rule**: do not build a path from the request without
checking it. `share_link` needs the permission `files:share`.

## Faults

| Status | `code` | When |
| --- | --- | --- |
| 422 | `E_VALIDATION` | a wrong path or time |
| 403 | `E_FORBIDDEN` | no tenant, no `files:share`, a forged or old link |
| 404 | `E_NOT_FOUND` | no such file |
| 413 | `E_TOO_LARGE` | over `max_size`; nothing is stored |
| 503 | `E_UNAVAILABLE` | a tenant has 8 uploads or 16 reads open, or 128 reads through its links |
| 500 | `E_INTERNAL` | a fault of disk or provider, or no `signing_key` |
| 502 | `E_UNCERTAIN` | nobody knows if a change was done: check first |

## Test it without a provider

Keep `kind = "local"` in `[storage]` and name the provider for release only:
`[flavors.release.storage]` with `kind = "s3"` and its settings, and
`[flavors.release.modules] use = ["s3"]`. The routes above are then tested as
they are.

## Limits

- `list_files` gives at most 10000 files, in one list.
- `local` does not sync to disk: after a power cut the newest files may be gone.
- A link cannot be taken back before its time.
- `local` takes a path of at most 31 folders: a deeper file would not be listed or
  counted. A temporary file that a killed process left is removed by a listing a
  day later.
- A link is for the storage entry that made it, also where two entries share one
  key. Links of an earlier release stay valid until they expire. While old and new
  workers run side by side, an old one refuses a link of a new one.
- An unfinished upload that the provider does not cancel is tried 5 times and then
  named in the log. Give the bucket a lifecycle rule that removes unfinished uploads,
  so nothing is paid for parts that stay.
