# Mail: send over SMTP

The module `mail` sends a mail to your SMTP relay. It builds the message, keeps
header injection out and says after a fault whether the mail may be on its way.
To receive mail see [mail-in.md](mail-in.md); to tell a user in the way they
chose see [notify.md](notify.md).

```toml
[server]
http_tcp = true
[modules]
use = ["mail"]
[mail]
host = "127.0.0.1"            # a relay or a test server on this computer
port = 1025
tls = "none"
sender = "shop@example.com"
```

```python
from dataclasses import dataclass

from vector2 import App, Caller, command, unit
from vector2.mail import Attachment, Mailer, Message


@dataclass
class Sent:
    id: str


@unit
class Invites:
    mailer: Mailer

    @command(allow="invites")
    async def send(self, email: str, number: int) -> Sent:
        message = Message(
            to=[email],
            subject=f"Invitation {number}",
            text="You are invited.",
            attachments=[Attachment("invite.txt", b"Friday at 8")],
        )
        return Sent(await self.mailer.send(message, key=f"invite-{number}"))


app = App(Invites, tokens={"ann-token": Caller("shop", "ann", ("invites",))})
```

`vector2 dev` (`tokens=` works in `dev` only), then:

```http
POST /invites/send?email=bob@example.com&number=7
authorization: Bearer ann-token
```

The relay gets the mail, and the answer is its `Message-ID`, as
`{"id":"<...@example.com>"}`.

## The message

`Message(to, subject, text)`, and if you want `html`, `cc`, `bcc`, `reply_to`
and `attachments`. `Attachment(filename, data, content_type)`; the type is
guessed from the name when you leave it out. Addresses are plain
(`name@example.com`), no display names. The subject is one line of at most 200
characters. `send(message, key=...)` makes the same `Message-ID` for the same
key. It does **not** stop a second send.

## A real relay

```toml
[mail]
host = "smtp.example.com"
tls = "starttls"
username = "shop"
sender = "shop@example.com"
```

The password is a secret: `vector2 secrets set mail.password --flavor release`.

| `[mail]` | Default | Limit and meaning |
| --- | --- | --- |
| `host` | required | name or address of the relay |
| `tls` | `"starttls"` | `starttls`, `implicit`, or `none` (only an address such as `127.0.0.1`) |
| `port` | 587, or 465 for `implicit` | `starttls` refuses 465 |
| `sender` | required | one plain address |
| `username`, `password` | none | both or neither; needed unless the relay is this computer |
| `ca_file` | the system's | certificates to trust in place of the system's |
| `verify_certificates` | `true` | only `true` |
| `timeout` | 20 | 1 to 120 seconds for one step; the whole send has four times that |
| `max_recipients` | 50 | 1 to 100, `to`, `cc` and `bcc` together |
| `max_message_bytes` | 40960 | 1024 to 40960, the built message |
| `max_attachment_bytes` | 28672 | 1 to 40960, all attachments before base64 (a third more in the message), not over `max_message_bytes` |

A wrong setting stops the start. `AUTH PLAIN` or `LOGIN`, only over TLS 1.2 or
1.3, and the certificate is always checked.

## Who may send

Nothing sends by itself: a route of yours calls `send`, so its `allow=` and
`rate=` decide who may. Do not let a caller choose address and text of a public
route, and set a `rate=` on a route that sends.

## Faults

| Raised | Answer | What happened |
| --- | --- | --- |
| `Invalid` | 422 `E_VALIDATION` | the message breaks a rule; nothing was sent |
| `Invalid`, `relay_refused:` | 422 `E_VALIDATION` | the relay refused for good; nothing was sent |
| `Unavailable`, `relay_unavailable:` | 503 `E_UNAVAILABLE` | not now; nothing was sent, send again later |
| `Uncertain`, `relay_unknown:` | 502 `E_UNCERTAIN` | the relay may have the mail; check before you send again |

The classes are in `vector2.errors`. A handler that lets them pass gives the
client that text, with the reply number of the relay. When the relay takes some
recipients and refuses others, the send succeeds and the log has a warning.

There is no queue: a relay that is down fails the call. For retries send from a
[job](jobs.md) and give `key=`.

## Test it without a relay

With the module [testing](testing.md) no mail leaves the computer: it is
checked, built and kept.

```python
from app import app
from vector2.testing import Client, caller


async def test_invite():
    async with Client(app) as client:
        ann = caller("ann", allow=["invites"])
        reply = await client.post("/invites/send?email=bob@example.com&number=7", caller=ann)
        assert reply.status == 200
        mail = (await client.sent.mails())[0]
        assert (mail.to, mail.subject) == (("bob@example.com",), "Invitation 7")
```

Add `"testing"` to `[modules] use` of the flavor `dev`.

## Limits

- A message is at most 40 KiB as built, so attachments reach 28672 bytes
  (`max_attachment_bytes`). Send a [link to a file](storage.md) for more.
- A send may take up to four times `timeout`, longer than the 30 seconds of a
  request (`[limits] request_deadline`). Then the caller gets 504 and does not
  know whether the mail went.
- A worker sends at most 16 mails at once. The next waits in order, and the wait
  is part of its time; without a free place it fails with `relay_unavailable`.
- One new connection for each mail, no stored queue, no delay, no templates.
