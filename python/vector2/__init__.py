"""Vector2API: write Python, run on a Rust HTTP/3 engine.

Names load on first use (PEP 562), so `import vector2` costs little and a
program pays only for the parts it uses.
"""

import importlib
from typing import TYPE_CHECKING

# name -> module that defines it. Loaded by __getattr__ below.
_LAZY = {
    "NativeExtension": "vector2._native",
    "Access": "vector2.authz.roles",
    "AccessCan": "vector2.authz.roles",
    "Can": "vector2.authz.roles",
    "Cors": "vector2.authz.roles",
    "Role": "vector2.authz.roles",
    "SIGNED_IN": "vector2.authz.roles",
    "StoredRoles": "vector2.authz.stored",
    "rule": "vector2.authz.roles",
    "agent_flow": "vector2.agents",
    "App": "vector2.api.app",
    "Limits": "vector2.api.app",
    "Server": "vector2.api.app",
    "flag": "vector2.config.flags",
    "Secret": "vector2.config.secret",
    "settings": "vector2.config.settings",
    "cached": "vector2.core.caching",
    "invalidate": "vector2.data.cached",
    "BoundaryError": "vector2.core.errors",
    "Conflict": "vector2.core.errors",
    "DatabaseError": "vector2.core.errors",
    "DeadlineExceeded": "vector2.core.errors",
    "Forbidden": "vector2.core.errors",
    "Invalid": "vector2.core.errors",
    "NotFound": "vector2.core.errors",
    "Overloaded": "vector2.core.errors",
    "ScopeError": "vector2.core.errors",
    "StartupError": "vector2.core.errors",
    "Unavailable": "vector2.core.errors",
    "VectorError": "vector2.core.errors",
    "on_start": "vector2.core.lifecycle",
    "on_stop": "vector2.core.lifecycle",
    "Call": "vector2.core.middleware",
    "Outcome": "vector2.core.middleware",
    "Reply": "vector2.core.reply",
    "Request": "vector2.core.reply",
    "after": "vector2.core.middleware",
    "before": "vector2.core.middleware",
    "rules": "vector2.core.rules",
    "Caller": "vector2.core.unit",
    "Inject": "vector2.core.unit",
    "Named": "vector2.core.unit",
    "MaxLen": "vector2.core.unit",
    "MinLen": "vector2.core.unit",
    "Range": "vector2.core.unit",
    "Rate": "vector2.core.route_limits",
    "AdaptiveLimit": "vector2.core.route_limits",
    "command": "vector2.core.unit",
    "contract": "vector2.core.unit",
    "provider": "vector2.core.unit",
    "query": "vector2.core.unit",
    "raw": "vector2.core.unit",
    "stream": "vector2.core.unit",
    "unit": "vector2.core.unit",
    "versioned": "vector2.core.versions",
    "Db": "vector2.data.db",
    "Deleted": "vector2.data.model",
    "Index": "vector2.data.model",
    "Model": "vector2.data.model",
    "Ref": "vector2.data.model",
    "Unique": "vector2.data.model",
    "key": "vector2.data.model",
    "now": "vector2.data.model",
    "version": "vector2.data.model",
    "Repo": "vector2.data.repo",
    "repo": "vector2.data.repo",
    "Given": "vector2.data.select",
    "Select": "vector2.data.select",
    "unscoped": "vector2.data.tenant",
    "Children": "vector2.data.view",
    "Count": "vector2.data.view",
    "Through": "vector2.data.view",
    "Contended": "vector2.data.tx",
    "outside": "vector2.data.tx",
    "EventRelay": "vector2.events",
    "event": "vector2.events",
    "event_id": "vector2.events",
    "listen": "vector2.events",
    "live_events": "vector2.events",
    "publish": "vector2.events",
    "job": "vector2.jobs",
    "job_id": "vector2.jobs",
    "pulse": "vector2.runtime",
    "Breaker": "vector2.runtime.breaker",
    "Channel": "vector2.runtime.flow",
    "ChannelClosed": "vector2.runtime.flow",
    "Flow": "vector2.runtime.flow",
    "Seq": "vector2.runtime.flow",
    "FlowClosed": "vector2.runtime.flow_shared",
    "SharedFlow": "vector2.runtime.flow_shared",
    "StateFlow": "vector2.runtime.flow_shared",
    "Subscription": "vector2.runtime.flow_shared",
    "TooManyListeners": "vector2.runtime.flow_shared",
    "channel": "vector2.runtime.flow",
    "seq": "vector2.runtime.flow",
    "Pool": "vector2.runtime.pools",
    "blocking": "vector2.runtime.pools",
    "cpu": "vector2.runtime.pools",
    "on": "vector2.runtime.pools",
    "Handle": "vector2.runtime.scope",
    "scope": "vector2.runtime.scope",
    "shield": "vector2.runtime.scope",
    "FileRef": "vector2.storage",
    "Storage": "vector2.storage",
    "Answer": "vector2.ai.knowledge",
    "cag": "vector2.ai.knowledge",
}

__all__ = [
    "Access",
    "AccessCan",
    "Can",
    "Cors",
    "Role",
    "SIGNED_IN",
    "StoredRoles",
    "rule",
    "Answer",
    "App",
    "BoundaryError",
    "Call",
    "Breaker",
    "Caller",
    "Channel",
    "ChannelClosed",
    "Children",
    "Conflict",
    "Count",
    "Given",
    "Through",
    "Contended",
    "DatabaseError",
    "Db",
    "Deleted",
    "flag",
    "versioned",
    "DeadlineExceeded",
    "EventRelay",
    "Flow",
    "FlowClosed",
    "SharedFlow",
    "StateFlow",
    "Subscription",
    "TooManyListeners",
    "Forbidden",
    "Handle",
    "Index",
    "Inject",
    "Named",
    "Invalid",
    "Limits",
    "MaxLen",
    "MinLen",
    "NativeExtension",
    "Model",
    "NotFound",
    "Outcome",
    "Reply",
    "Request",
    "Overloaded",
    "FileRef",
    "Pool",
    "Range",
    "Rate",
    "AdaptiveLimit",
    "Repo",
    "Ref",
    "ScopeError",
    "Secret",
    "Select",
    "Seq",
    "Server",
    "Storage",
    "StartupError",
    "Unavailable",
    "Unique",
    "VectorError",
    "blocking",
    "after",
    "agent_flow",
    "before",
    "cached",
    "cag",
    "channel",
    "command",
    "contract",
    "cpu",
    "event",
    "event_id",
    "invalidate",
    "on_start",
    "on_stop",
    "job",
    "job_id",
    "key",
    "listen",
    "live_events",
    "now",
    "on",
    "repo",
    "outside",
    "provider",
    "publish",
    "pulse",
    "query",
    "raw",
    "rules",
    "scope",
    "seq",
    "settings",
    "shield",
    "stream",
    "unit",
    "unscoped",
    "version",
]


def __getattr__(name: str):
    module = _LAZY.get(name)
    if module is None:
        raise AttributeError(f"module {__name__!r} has no attribute {name!r}")
    value = getattr(importlib.import_module(module), name)
    globals()[name] = value
    return value


def __dir__() -> list[str]:
    return sorted(set(globals()) | set(_LAZY))


if TYPE_CHECKING:
    from vector2._native import NativeExtension
    from vector2.authz.roles import SIGNED_IN, Access, AccessCan, Can, Cors, Role, rule
    from vector2.authz.stored import StoredRoles
    from vector2.api.app import App, Limits, Server
    from vector2.agents import agent_flow
    from vector2.events import EventRelay, event, event_id, listen, live_events, publish
    from vector2.jobs import job, job_id
    from vector2.runtime import pulse
    from vector2.runtime.breaker import Breaker
    from vector2.config.settings import settings
    from vector2.core.caching import cached
    from vector2.data.cached import invalidate
    from vector2.core.lifecycle import on_start, on_stop
    from vector2.core.middleware import Call, Outcome, after, before
    from vector2.core.reply import Reply, Request
    from vector2.core.rules import rules
    from vector2.core.route_limits import AdaptiveLimit, Rate
    from vector2.data.db import Db
    from vector2.data.repo import Repo, repo
    from vector2.storage import FileRef, Storage
    from vector2.core.errors import (
        BoundaryError,
        Conflict,
        DatabaseError,
        DeadlineExceeded,
        Forbidden,
        Invalid,
        NotFound,
        Overloaded,
        ScopeError,
        StartupError,
        Unavailable,
        VectorError,
    )
    from vector2.runtime.flow import Channel, ChannelClosed, Flow, Seq, channel, seq
    from vector2.runtime.flow_shared import FlowClosed, SharedFlow, StateFlow, Subscription, TooManyListeners
    from vector2.data.model import Deleted, Index, Model, Ref, Unique, key, now, version
    from vector2.config.flags import flag
    from vector2.core.versions import versioned
    from vector2.runtime.pools import Pool, blocking, cpu, on
    from vector2.runtime.scope import Handle, scope, shield
    from vector2.config.secret import Secret
    from vector2.data.select import Select
    from vector2.data.tenant import unscoped
    from vector2.data.tx import Contended, outside
    from vector2.core.unit import (
        Caller,
        Inject,
        MaxLen,
        Named,
        MinLen,
        Range,
        command,
        contract,
        provider,
        query,
        raw,
        stream,
        unit,
    )
