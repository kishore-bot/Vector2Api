"""What the order routes take, as dataclasses."""

from dataclasses import dataclass
from typing import Annotated

from vector2 import MaxLen, Range


@dataclass
class NewOrder:
    product: Annotated[str, MaxLen(40)]
    quantity: Annotated[int, Range(1, 20)]
