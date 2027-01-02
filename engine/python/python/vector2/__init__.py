"""Vector2API: write typed classes in Python, and a Rust engine serves them."""

from vector2._engine import (
    App, Caller, ClientAddress, CookieSession, Feature, Flow, LastEventId, Request, Secret, Send, Server, Session, Stats, combine,
    contract, merge,
)
from vector2._scopes import scope, together
from vector2.after import on_success
from vector2.answer import Accepted, Created, Header, IsSuccess, MessageText, NoContent, Ok, Plain, Wrapped
from vector2.forms import Form, MaxSize, Types, Upload
from vector2.outs import Download, File, Html, Media, Redirect, Reply, SetCookie, Text
from vector2.pools import blocking, cpu, on
from vector2.declare import (
    Inject, command, event, on_start, on_stop, provider, query, raw, repo, service, session, settings, state, stream, unit, versioned,
)
from vector2.errors import (
    Conflict, DeadlineExceeded, Forbidden, Invalid, NotFound, Problem, RateLimited, SessionClosed, SessionFull, StartupError, TooLarge, Unauthorized,
    Unavailable, Uncertain, VectorError,
)
from vector2.hooks import Call, around, guard, on_error
from vector2.fields import (
    AdaptiveLimit, Cookie, Email, Json, MaxLen, MinLen, Named, Pattern, Query, Range, Rate, Schemes, Url,
)

__all__ = [
    "Accepted", "AdaptiveLimit", "App", "Call", "Caller", "ClientAddress", "Conflict", "Cookie", "CookieSession",
    "Created",
    "DeadlineExceeded", "Download", "Email", "Feature", "File", "Flow", "Forbidden", "Form", "Header", "Html", "Inject",
    "Invalid", "IsSuccess", "Json", "LastEventId", "MaxLen", "MaxSize", "Media", "MessageText", "MinLen", "Named",
    "NoContent", "NotFound", "Ok", "Pattern", "Plain", "Problem", "Query", "Range", "Rate", "RateLimited",
    "Redirect", "Reply", "Request", "Schemes", "Secret", "Send", "Server", "Session", "SessionClosed", "SessionFull", "SetCookie",
    "StartupError", "Stats", "Text", "TooLarge", "Types", "Unauthorized", "Unavailable", "Uncertain", "Upload",
    "Url", "VectorError", "Wrapped", "around", "blocking", "combine", "command", "contract", "cpu", "event", "guard", "merge", "on", "on_error", "on_start",
    "on_stop", "on_success", "provider", "query", "raw", "repo", "scope", "service", "session", "settings", "state", "stream",
    "together", "unit", "versioned",
]
