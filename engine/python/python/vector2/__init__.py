"""Vector2API: write typed classes in Python, and a Rust engine serves them."""

from vector2._engine import App, Caller, ClientAddress, Feature, Flow, LastEventId, Secret, Send, Server, Session, Stats, contract
from vector2._scopes import together
from vector2.after import on_success
from vector2.answer import Accepted, Created, Header, IsSuccess, MessageText, NoContent, Ok, Plain, Wrapped
from vector2.declare import (
    Inject, command, event, on_start, on_stop, provider, query, repo, service, session, settings, state, stream, unit, versioned,
)
from vector2.errors import (
    Conflict, DeadlineExceeded, Forbidden, Invalid, NotFound, Problem, RateLimited, SessionClosed, StartupError, TooLarge, Unauthorized,
    Unavailable, Uncertain, VectorError,
)
from vector2.hooks import Call, around, guard, on_error
from vector2.fields import (
    AdaptiveLimit, Cookie, Email, Json, MaxLen, MinLen, Named, Pattern, Query, Range, Rate, Schemes, Url,
)

__all__ = [
    "Accepted", "AdaptiveLimit", "App", "Call", "Caller", "ClientAddress", "Conflict", "Cookie", "Created",
    "DeadlineExceeded", "Email", "Feature", "Flow", "Forbidden", "Header", "Inject", "Invalid", "IsSuccess", "Json",
    "LastEventId", "MaxLen", "MessageText", "MinLen", "Named", "NoContent", "NotFound", "Ok", "Pattern",
    "Plain", "Problem", "Query", "Range", "Rate", "RateLimited", "Schemes", "Secret", "Send", "Server",
    "Session", "SessionClosed", "StartupError", "Stats", "TooLarge", "Unauthorized", "Unavailable",
    "Uncertain", "Url", "VectorError", "Wrapped", "around", "command", "contract", "event", "guard",
    "on_error", "on_start", "on_stop", "on_success", "provider", "query", "repo", "service", "session",
    "settings", "state", "stream", "together", "unit", "versioned",
]
