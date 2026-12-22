"""A2A agent card served at `/.well-known/agent-card.json`, typed so the framework accepts it.

Spec: Agent2Agent (A2A) protocol, version 0.3.0. Target: 0.3.0. Same caveat as `a2a.py`: the
field names are checked against the spec before a release.

The card is static and opt-in. The app writes its own skills, because a card built from the
operations of the Policy would need a bare dict, which the framework refuses. The card is public:
discovery needs no caller. Add `agent_card_unit(card)` to the App to serve it.
"""

from dataclasses import dataclass, field
from typing import Annotated
from urllib.parse import urlsplit

from vector2.core.errors import StartupError
from vector2.core.unit import MaxLen, query, unit

SPEC = "0.3.0"
LOOPBACK = frozenset({"localhost", "127.0.0.1", "::1"})
MAX_SKILLS = 64


@dataclass(frozen=True, slots=True)
class AgentSkill:
    id: Annotated[str, MaxLen(128)]
    name: Annotated[str, MaxLen(128)]
    description: Annotated[str, MaxLen(1000)] = ""
    tags: Annotated[list[str], MaxLen(16)] = field(default_factory=list)


@dataclass(frozen=True, slots=True)
class AgentCapabilities:
    streaming: bool = False
    pushNotifications: bool = False


@dataclass(frozen=True, slots=True)
class AgentCard:
    """The card. `url` is the address of the A2A endpoint. https is required, http only for loopback."""

    name: Annotated[str, MaxLen(128)]
    description: Annotated[str, MaxLen(1000)]
    url: Annotated[str, MaxLen(2048)]
    version: Annotated[str, MaxLen(64)]
    protocolVersion: Annotated[str, MaxLen(16)] = SPEC
    capabilities: AgentCapabilities = field(default_factory=AgentCapabilities)
    defaultInputModes: Annotated[list[str], MaxLen(8)] = field(default_factory=lambda: ["text"])
    defaultOutputModes: Annotated[list[str], MaxLen(8)] = field(default_factory=lambda: ["text"])
    skills: Annotated[list[AgentSkill], MaxLen(MAX_SKILLS)] = field(default_factory=list)

    def __post_init__(self) -> None:
        if not self.name.strip() or not self.version.strip():
            raise StartupError("The agent card needs a name and a version.")
        parts = urlsplit(self.url)
        local = parts.hostname in LOOPBACK
        if not parts.hostname or parts.scheme not in ("https", "http") or (parts.scheme == "http" and not local):
            raise StartupError("The agent card URL must be https, or http on a loopback address.")


def agent_card_unit(card: AgentCard, *, path: str = "/.well-known") -> type:
    """A unit with `GET /.well-known/agent-card.json`, returning `card`."""
    if not isinstance(card, AgentCard):
        raise StartupError("agent_card_unit needs an AgentCard.")

    @unit(path=path)
    class AgentCardRoute:
        @query(path="/agent-card.json", public=True, mcp=False)
        def card(self) -> AgentCard:
            return card

    return AgentCardRoute
