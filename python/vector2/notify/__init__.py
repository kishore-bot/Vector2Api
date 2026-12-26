"""SMS and push messages. An app asks for `Sms` or `Push` by type:

    sms: Sms
    await self.sms.send("+15005550006", "Your parcel is here")

`[sms]` sends through Twilio and `[push]` through Firebase Cloud Messaging. Add
`SmsOutbox` or `PushOutbox` to the units to send through the job queue. In tests
pass `FakeSms()` or `FakePush()` in `provide=`.
"""

from vector2.notify import part as _part  # noqa: F401, registers the notify part with the core
from vector2.notify.errors import NotifyError
from vector2.notify.push import FakePush, Push, PushMessage, PushSettings
from vector2.notify.sms import FakeSms, Sms, SmsMessage, SmsSettings


def __getattr__(name: str):
    # The outboxes are units with jobs, so they load only for an app that lists one.
    if name in ("SmsOutbox", "PushOutbox"):
        from vector2.notify import outbox

        return getattr(outbox, name)
    raise AttributeError(name)


__all__ = ["FakePush", "FakeSms", "NotifyError", "Push", "PushMessage", "PushOutbox", "PushSettings", "Sms",
           "SmsMessage", "SmsOutbox", "SmsSettings"]
