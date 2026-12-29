"""The answer that a test gives to a call of `vector2.http`."""

import dataclasses


@dataclasses.dataclass(frozen=True, slots=True)
class Reply:
    """`json` is a dataclass or plain values; `body` is bytes, for an answer that
    is not made from them. `status` outside 200 to 299 is a `Refused` in the app."""

    json: object = None
    status: int = 200
    body: bytes | None = None

    def __post_init__(self):
        if self.json is not None and self.body is not None:
            raise TypeError("a Reply takes json= or body=, not both")
