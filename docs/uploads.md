# Uploads that go on after a cut

The files land in [storage](storage.md).

A client sends a large file in parts. After a lost connection it asks how far it
got and sends the rest. The protocol is [tus 1.0](https://tus.io), with the
extensions creation, expiration and termination.

The IETF draft "Resumable Uploads for HTTP" is not used: on 27 December 2026 it
is still a draft (revision 16, in last call), and clients such as tus-js-client
and Uppy speak tus 1.0 and offer the draft only as experimental.

## Use it

```toml
[modules]
use = ["local", "uploads"]

[storage]
kind = "local"
max_size = 1073741824        # the finished file must fit here too

[uploads]
max_size = 1073741824
```

```python
from vector2.uploads import Uploads

@unit
class Videos:
    uploads: Uploads

    @command(allow="uploads:write")
    async def publish(self, upload_id: str) -> str:
        done = await self.uploads.finished(upload_id)
        return done.ref.path
```

```js
new tus.Upload(file, {
  endpoint: "/uploads",
  headers: { authorization: "Bearer " + token },
  metadata: { filename: file.name, filetype: file.type },
  onSuccess() { /* send the value of ?id= of upload.url to your handler */ },
}).start();
```

The server reads a part as it arrives, so a chunk size is not needed: the whole
file may come in one `PATCH`. It is stored in segments of 8 MiB, and after a cut
the client goes on where the last stored byte is. A connection
of HTTP/1.1 or HTTP/2 takes no new request after 15 minutes; an upload that runs then
goes on to its end.

## Settings

| Key | Default | Meaning |
| --- | --- | --- |
| `path` | `/uploads` | The path of the protocol |
| `storage` | `""` | The entry of `[storage]` |
| `permission` | `uploads:write` | What the signed-in user needs |
| `max_size` | 52428800 | The biggest file, at most 8 GiB |
| `max_open` | 5 | Uploads of one user that are not complete, 1 to 5 |
| `hours` | 24 | How long an upload may take and is kept, 1 to 168 |

## Rules

- Every request needs a signed-in user with a tenant and the permission. A user
  sees only their own uploads; another number is "not found".
- Segments are files of the storage. While a request runs, at most 8 MiB of it
  is in memory. A client that sends slower than 16 KiB a second after the first
  `request_deadline` is cut off. An upload may have 1100 segments, so very many
  small `PATCH` requests for one file end with 413.
- `[limits] max_body_bytes` does not apply to these requests: `max_size` does.
- With the module `files`, the `[files] quota` counts uploads too: an upload that
  would pass it is refused with 507 when it starts. The declared lengths of the
  user's other open uploads count. It is asked again for each part that is
  stored, so users of one tenant do not pass it together: the later `PATCH` gets
  507.
  What one worker writes at the same moment counts too. Parts that other workers or
  WebDAV write in that moment are seen when they are stored, so the sum can pass the
  quota by those.
- One user may send 4 uploads at the same moment; another is refused with 429.
- Two requests for the same upload at the same moment, as after a lost connection: the
  newer one goes on, and the older one stores nothing more and gets 409. This counts in
  one worker. Clients of tus ask with `HEAD` and go on by themselves.
- `finished` makes one file of the parts. It happens inside the request of your
  handler, so a very large file must be joined within `request_deadline`
  (30 seconds): raise it for big files.
- The file is `uploads/ID.EXT` of the tenant. It belongs to the app: delete it
  when you do not keep it. `name` and `type` are what the client said.
- Old uploads are removed every hour, of all users, and when their user starts a
  new one. The module notes each upload under a tenant of its own, named with a
  control character, which no login gives.
- The parts lie in the folder `_uploads` of the tenant's storage. Your own
  `Storage.list_files("")` shows them.
- The last 1000 finished uploads of a user are remembered, so `finished` may be
  asked again for them. Older ones are forgotten before their `hours`; the files
  stay.
- `max_open` holds also for requests at the same moment: the uploads are counted
  again after each is written down.
- A browser on another origin needs `[cors]` to expose `Location`,
  `Upload-Offset`, `Upload-Length` and `Upload-Expires`.
