# Privacy

Vector2API sends no usage data, no crash reports and no statistics to its authors or to
anyone else. This program will not transfer any information to other networked systems
unless specifically requested by the user or the person installing or operating it.

Requests that you start yourself:

| What you do | What is sent, and to whom |
| --- | --- |
| `vector2 audit` | Names and versions of your packages, to the server of the OSV database |
| `vector2 install`, `uv`, `pip` | What an installer asks of the package index you use |
| `vector2 advise` and the assistant of Vector Studio, when you set up an AI | The text that `--show` prints, to the AI in your settings |
| A module with a service you set up (database, mail, storage, AI provider, broker) | What your app sends, to the address in your settings |

An app that you build with Vector2API handles the data of its own users. What it stores
and sends is decided by you.
