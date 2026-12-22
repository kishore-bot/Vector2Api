"""AsyncAPI 3.0 description of declared events and their listeners.

Spec: AsyncAPI 3.0 (channels, operations and components); the exact 3.0.x patch
version was NOT verified in the session that wrote this code. Each event is one
channel and one message. The message is a CloudEvents 1.0 envelope
(see vector2.events.cloudevents) whose `data` uses the same JSON schema as the
OpenAPI export.

Built offline from the app declaration, like the OpenAPI export.
"""

from typing import TYPE_CHECKING, Any

from vector2.api.openapi import _shape
from vector2.core.types import shape_of
from vector2.events.cloudevents import STRUCTURED

if TYPE_CHECKING:
    from vector2.api.app import App

ASYNCAPI_VERSION = "3.0.0"


def _envelope(name: str, payload: dict) -> dict:
    return {
        "type": "object",
        "required": ["specversion", "id", "source", "type", "data"],
        "properties": {
            "specversion": {"const": "1.0"},
            "id": {"type": "string", "minLength": 1},
            "source": {"type": "string", "minLength": 1, "format": "uri-reference"},
            "type": {"const": f"vector2.event.{name}"},
            "datacontenttype": {"const": "application/json"},
            "time": {"type": "string", "format": "date-time"},
            "subject": {"type": "string"},
            "data": payload,
        },
        "additionalProperties": True,
    }


def asyncapi(app: "App") -> dict[str, Any]:
    """Build an AsyncAPI document for the app's events. Empty when the app declares none."""
    return asyncapi_from_bus(app._graph.events)


def asyncapi_from_bus(bus) -> dict[str, Any]:
    """Build the document from a compiled EventBus, or None when there are no events.
    Listeners need a database when the app starts, so tests use this function directly."""
    channels: dict[str, Any] = {}
    operations: dict[str, Any] = {}
    messages: dict[str, Any] = {}
    schemas: dict[str, Any] = {}
    if bus is not None:
        for event_type in sorted(bus._events, key=lambda item: item.__name__):
            name = event_type.__name__
            payload = _shape(shape_of(event_type, name), request=False)
            schemas[name] = _envelope(name, payload)
            messages[name] = {"name": name, "contentType": STRUCTURED,
                              "payload": {"$ref": f"#/components/schemas/{name}"}}
            channels[name] = {
                "address": f"vector2.events.{name}",
                "messages": {name: {"$ref": f"#/components/messages/{name}"}},
            }
            operations[f"publish.{name}"] = {
                "action": "send",
                "channel": {"$ref": f"#/channels/{name}"},
                "messages": [{"$ref": f"#/channels/{name}/messages/{name}"}],
            }
        for listener in bus._declarations:
            if listener.owner is None:
                continue  # Broker relays are not app listeners.
            event_name = listener.event_type.__name__
            operations[f"listen.{listener.name}"] = {
                "action": "receive",
                "channel": {"$ref": f"#/channels/{event_name}"},
                "title": f"Listener {listener.name}",
                "messages": [{"$ref": f"#/channels/{event_name}/messages/{event_name}"}],
            }
    return {
        "asyncapi": ASYNCAPI_VERSION,
        "info": {"title": "Vector2API", "version": "unversioned"},
        "defaultContentType": STRUCTURED,
        "channels": channels,
        "operations": operations,
        "components": {"messages": messages, "schemas": schemas},
    }
