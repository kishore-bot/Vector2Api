# Smaller answers: `compression`

```bash
vector2 install compression
```

```toml
[modules]
use = ["compression"]

[compression]
```

The module in `use` is enough; the section is for other values. From then on answers go out as
zstd, brotli or gzip, whichever the client takes, in this order.

| Key | Default | Meaning |
| --- | --- | --- |
| `enabled` | `true` | `false` in a flavor turns it off there |
| `threshold` | `1024` | smaller bodies go out as they are |
| `codings` | `["zstd", "br", "gzip"]` | which ones, best first |

- Pictures, videos, sound, PDF, archives and fonts are left as they are: they are
  compressed already.
- It costs processor time to save network. Between servers in one building it
  rarely pays.
- When a proxy in front compresses (nginx, a CDN), leave it to the proxy and do not
  install this.
- At most 4 bodies are compressed at once in a worker and 12 wait. More go out
  uncompressed: an answer never waits long for it.
