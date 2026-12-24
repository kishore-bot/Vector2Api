"""Typed HTTP route admission policies."""

from dataclasses import dataclass
from typing import Literal

_SECONDS = {"second": 1, "minute": 60, "hour": 3600}


@dataclass(frozen=True, slots=True)
class Rate:
    """Requests allowed per caller in one window, beginning with the first request."""

    requests: int
    per: Literal["second", "minute", "hour"] = "minute"

    def __post_init__(self) -> None:
        if type(self.requests) is not int or not 1 <= self.requests <= 2**32 - 1:
            raise ValueError("Rate requests must be an integer from 1 to 4294967295")
        if not isinstance(self.per, str) or self.per not in _SECONDS:
            raise ValueError("Rate per must be 'second', 'minute', or 'hour'")

    def _spec(self) -> tuple[int, int]:
        return self.requests, _SECONDS[self.per]


@dataclass(frozen=True, slots=True)
class AdaptiveLimit:
    """Concurrency bounds per worker and the route's target handler latency in milliseconds."""

    minimum: int
    maximum: int
    target_ms: int

    def __post_init__(self) -> None:
        if (type(self.minimum) is not int or type(self.maximum) is not int
                or not 1 <= self.minimum <= self.maximum <= 65535):
            raise ValueError("AdaptiveLimit needs 1 <= minimum <= maximum <= 65535")
        if type(self.target_ms) is not int or not 1 <= self.target_ms <= 2**32 - 1:
            raise ValueError("AdaptiveLimit target_ms must be an integer from 1 to 4294967295")

    def _spec(self) -> tuple[int, int, int]:
        return self.minimum, self.maximum, self.target_ms
