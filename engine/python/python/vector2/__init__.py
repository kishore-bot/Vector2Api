"""Vector2API: write typed classes in Python, and a Rust engine serves them."""

from vector2._engine import App, Caller, ClientAddress, Secret, Server, Stats
from vector2.declare import Inject, command, on_start, on_stop, provider, query, settings, stream, unit
from vector2.errors import Conflict, Forbidden, Invalid, NotFound, StartupError, Unavailable, VectorError
from vector2.fields import AdaptiveLimit, Email, MaxLen, MinLen, Named, Pattern, Range, Rate, Schemes, Url

__all__ = [
    "AdaptiveLimit", "App", "Caller", "ClientAddress", "Conflict", "Email", "Forbidden", "Inject", "Invalid",
    "MaxLen", "MinLen", "Named", "NotFound", "Pattern", "Range", "Rate", "Schemes", "Secret", "Server",
    "StartupError", "Stats", "Unavailable", "Url", "VectorError", "command", "on_start", "on_stop", "provider",
    "query", "settings", "stream", "unit",
]
