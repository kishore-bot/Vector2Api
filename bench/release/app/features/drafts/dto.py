from dataclasses import dataclass
from datetime import datetime
from typing import Annotated

from vector2 import MaxLen, MinLen


@dataclass
class NewDraft:
    title: Annotated[str, MinLen(1), MaxLen(80)]
    text: Annotated[str, MaxLen(2000)]


@dataclass
class DraftOut:
    id: int
    title: str
    text: str
    created: datetime


@dataclass
class DraftPage:
    items: list[DraftOut]
    next: str | None
