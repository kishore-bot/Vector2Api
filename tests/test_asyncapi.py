"""AsyncAPI 3.0 export of declared events and their listeners."""

import json
from dataclasses import dataclass

from vector2 import App, event, listen, unit
from vector2.cli.export import write_export
from vector2.api.asyncapi import asyncapi


@event
@dataclass(frozen=True)
class Placed:
    order_id: int
    note: str = ""


@unit
class Orders:
    publishes = (Placed,)


@unit
class Mailer:
    @listen(Placed, retries=1)
    async def mail(self, order: Placed) -> None:
        return None


def _app():
    return App(Orders, Mailer, config={})


def test_document_is_asyncapi_3_with_one_channel_per_event():
    document = asyncapi(_app())
    assert document["asyncapi"] == "3.0.0"
    assert document["channels"]["Placed"]["address"] == "vector2.events.Placed"
    assert document["operations"]["publish.Placed"]["action"] == "send"


def test_listeners_receive_from_the_event_channel():
    document = asyncapi(_app())
    listener = [key for key in document["operations"] if key.startswith("listen.")]
    assert len(listener) == 1
    operation = document["operations"][listener[0]]
    assert operation["action"] == "receive"
    assert operation["channel"] == {"$ref": "#/channels/Placed"}


def test_messages_are_cloudevents_with_the_payload_schema():
    document = asyncapi(_app())
    assert document["defaultContentType"] == "application/cloudevents+json"
    message = document["components"]["messages"]["Placed"]
    assert message["contentType"] == "application/cloudevents+json"
    envelope = document["components"]["schemas"]["Placed"]
    assert envelope["properties"]["specversion"] == {"const": "1.0"}
    assert envelope["properties"]["type"] == {"const": "vector2.event.Placed"}
    assert "data" in envelope["required"]
    payload = envelope["properties"]["data"]
    assert payload["type"] == "object"
    assert set(payload["properties"]) == {"order_id", "note"}


def test_references_resolve_inside_the_document():
    document = asyncapi(_app())
    assert "Placed" in document["components"]["schemas"]
    assert "Placed" in document["components"]["messages"]
    assert "Placed" in document["channels"]


def test_app_without_events_gives_empty_sections():
    document = asyncapi(_empty_app())
    assert document["channels"] == {}
    assert document["operations"] == {}


def _empty_app():
    @unit
    class Quiet:
        pass

    return App(Quiet, config={})


def test_export_writes_deterministic_json(tmp_path):
    destination = tmp_path / "asyncapi.json"
    first = write_export(_app(), "asyncapi", destination)
    content = destination.read_bytes()
    assert first == [destination]
    assert json.loads(content)["asyncapi"] == "3.0.0"
    write_export(_app(), "asyncapi", destination)
    assert destination.read_bytes() == content
