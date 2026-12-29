# Inbound mail from a signed gateway

To send mail see [mail.md](mail.md).

Enable the webhooks module with its job database and data sealing key. Give the gateway its own sender subclass and vault secret, as for other HMAC webhooks.

~~~python
from vector2 import unit
from vector2.webhooks import Delivery, InboundMail, MailGateway, webhook


class SupportGateway(MailGateway):
    pass


@unit
class Inbox:
    @webhook("/support-mail", sender=SupportGateway, kinds=("mail.received",))
    async def received(self, mail: InboundMail, delivery: Delivery) -> None:
        ...
~~~

~~~toml
[webhooks.supportgateway]
kind = "webhooks"
tenant = "support"
max_bytes = 400000
~~~

Set `webhooks.supportgateway.secret` in the vault. The gateway sends JSON with `id`, `type`, `raw` (standard base64 of the original MIME bytes) and optional `spf`, `dkim`, `dmarc` values such as `pass` or `fail`. Sign the timestamp, a dot and the exact JSON bytes with HMAC-SHA256. The default headers are `x-timestamp` (Unix seconds) and `x-signature` (`sha256=` and the hex digest).

The receiver verifies the signature and age before parsing. The configured tenant scopes storage. Within a webhook's replay retention window, the same signed delivery ID or the same raw MIME bytes produce one job. Jobs may retry, so handlers should use idempotent writes.

The MIME limit is 256 KiB, with up to 32 parts and 8 levels. Decoded parts are limited to 128 KiB. The combined plain text and the combined HTML each have 32 KiB limits. Text parts are UTF-8, US-ASCII, ISO-8859-1 or windows-1252; a mail with another charset is answered as wrong. The reader handles ordinary multipart boundaries and folded headers.

`sender` and `recipients` are the addresses alone (at most 64 recipients), and `sender_name` is the shown name of the sender. Encoded words (RFC 2047) in the subject, the shown name and file names are decoded, and file names may have the form of RFC 2231. The subject, the name and the message id are cut at 998 characters.

Treat the sender and the recipients as claims of the message. SPF, DKIM and DMARC are reports from the gateway, and the display sender does not establish identity. Attachment names are display labels and contents are base64 strings. Treat the attachments as untrusted files and HTML as data. The receiver never replies automatically. If a handler sends a reply, suppress it when `mail.automatic` is true (automatic answers, lists, bulk mail and bounces).
