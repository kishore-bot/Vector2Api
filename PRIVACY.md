# Privacy

Vector2API sends no usage data, no crash reports and no statistics to its authors or to
anyone else. This program will not transfer any information to other networked systems
unless specifically requested by the user or the person installing or operating it.

A served app keeps the failures of the engine in `.vector/faults/` on its own computer, without
messages and values. `vector2 report` shows them to you and sends nothing.
[docs/report.md](docs/report.md) says what is in it.

Requests that you start yourself:

| What you do | What is sent, and to whom |
| --- | --- |
| `vector2 audit` | Names and versions of your packages, to the server of the OSV database |
| `vector2 install`, `uv`, `pip` | What an installer asks of the package index you use |
| Vector2 AI: `vector2 advise`, the assistant of Vector Studio and the tool `advise`, after your yes (`--allow`) | See below, to our server and from there to Google Gemini |
| The same with an AI of your own | The text that `--show` prints, to the AI in your settings |
| `vector2 report --send`, after you typed yes | The text that it printed and your own line of words, to our server at Vercel. It keeps the newest 500 for at most 180 days, without your address |
| A module with a service you set up (database, mail, storage, AI provider, broker) | What your app sends, to the address in your settings |

## Vector2 AI

The built-in AI (from the version after 2.0.0b1) sends nothing before you allow it for an
app, on your computer. `vector2 advise --show` prints the whole text at any time.

- **What is sent:** codes, levels, places and texts of the problems that `vector2 check`
  found; of each route the method, path, handler, permission and the names of its tables
  and events; your question and the last messages of the talk. Stored secrets, folder names
  of your computer and what looks like a key are taken out before.
- **What is never sent:** source code, rows, bodies, secrets, keys and mail addresses of an
  account; there is no account.
- **Our server** runs at Vercel. It stores no question and no answer. For the limits it
  counts, for at most two days, how much a caller used, under a number that is made from the
  network address with a secret and is another one each day. Vercel keeps its usual access
  logs, which hold the address.
- **Google** answers with Gemini as a paid service: it does not use the texts to improve its
  products and keeps them for a limited time to find misuse (terms read on 29 December 2026).
- **Stop:** `vector2 advise --forbid`, or `provider = "off"` in `[advisor]`.

An app that you build with Vector2API handles the data of its own users. What it stores
and sends is decided by you.
