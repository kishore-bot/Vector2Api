"""Vector2API: write typed classes in Python, and a Rust engine serves them."""

from vector2._engine import App, Caller, ClientAddress, Feature, Flow, LastEventId, Secret, Send, Server, Session, Stats, contract
from vector2._scopes import together
from vector2.after import on_success
from vector2.answer import Accepted, Created, Header, IsSuccess, MessageText, NoContent, Ok, Plain, Wrapped
from vector2.forms import Form, MaxSize, Types, Upload
from vector2.outs import File, Html, Media, Redirect, Reply, SetCookie, Text
from vector2.declare import (
    Inject, command, event, on_start, on_stop, provider, query, repo, service, session, settings, state, stream, unit, versioned,
)
from vector2.errors import (
    Conflict, DeadlineExceeded, Forbidden, Invalid, NotFound, Problem, RateLimited, SessionClosed, StartupError, TooLarge, Unauthorized,
    Unavailable, Uncertain, VectorError,
)
from vector2.hooks import Call, around, guard, on_error
from vector2.fields import AdaptiveLimit, Email, MaxLen, MinLen, Named, Pattern, Range, Rate, Schemes, Url

__all__ = [
    "Form", "MaxSize", "Types", "Upload",
    "File", "Html", "Media", "Redirect", "Reply", "SetCookie", "Text",
    "on_success", "Accepted", "Created", "Header", "IsSuccess", "MessageText", "NoContent", "Ok", "Plain", "Wrapped",
    "AdaptiveLimit", "App", "Call", "Caller", "ClientAddress", "Conflict", "DeadlineExceeded", "Email", "Feature", "Flow", "Forbidden", "Inject", "Invalid", "LastEventId",
    "MaxLen", "MinLen", "Named", "NotFound", "Pattern", "Problem", "Range", "Rate", "RateLimited", "Schemes", "Secret", "Send", "Server", "Session", "SessionClosed",
    "StartupError", "Stats", "TooLarge", "Unauthorized", "Unavailable", "Uncertain", "Url", "VectorError", "around", "command", "contract", "event", "guard", "on_error", "on_start", "on_stop", "provider",
    "query", "repo", "service", "session", "settings", "state", "stream", "together", "unit", "versioned",
]
