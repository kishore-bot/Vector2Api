"""AsyncAPI 3.0 export of declared events and their listeners."""

import json
from dataclasses import dataclass

from vector2 import event, listen, unit
from vector2.api.asyncapi import asyncapi_from_bus
from vector2.cli.main import main
from vector2.events.bus import EventBus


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


def _document(*units):
    # Build the bus directly: a durable listener needs a database when an App starts.
    return asyncapi_from_bus(EventBus.build(units))


def test_document_is_asyncapi_3_with_one_channel_per_event():
    document = _document(Orders, Mailer)
    assert document["asyncapi"] == "3.0.0"
    assert document["channels"]["Placed"]["address"] == "vector2.events.Placed"
    assert document["operations"]["publish.Placed"]["action"] == "send"


def test_listeners_receive_from_the_event_channel():
    document = _document(Orders, Mailer)
    listeners = [key for key in document["operations"] if key.startswith("listen.")]
    assert len(listeners) == 1
    operation = document["operations"][listeners[0]]
    assert operation["action"] == "receive"
    assert operation["channel"] == {"$ref": "#/channels/Placed"}


def test_messages_are_cloudevents_with_the_payload_schema():
    document = _document(Orders, Mailer)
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
    document = _document(Orders, Mailer)
    assert "Placed" in document["components"]["schemas"]
    assert "Placed" in document["components"]["messages"]
    assert "Placed" in document["channels"]


def test_no_events_gives_empty_sections():
    document = asyncapi_from_bus(None)
    assert document["channels"] == {}
    assert document["operations"] == {}


def test_cli_exports_with_and_without_an_explicit_target(tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    (tmp_path / "app.py").write_text(
        "from vector2 import App, event, unit\n"
        "from dataclasses import dataclass\n"
        "@event\n"
        "@dataclass(frozen=True)\n"
        "class Placed:\n"
        "    order_id: int\n"
        "@unit\n"
        "class Orders:\n"
        "    publishes = (Placed,)\n"
        "app = App(Orders, config={})\n",
        encoding="utf-8",
    )
    default_out = tmp_path / "default.json"
    assert main(["export", "--asyncapi", "--output", str(default_out)]) == 0
    assert json.loads(default_out.read_text(encoding="utf-8"))["asyncapi"] == "3.0.0"
    explicit_out = tmp_path / "explicit.json"
    assert main(["export", "--asyncapi", "app.py", "--output", str(explicit_out)]) == 0
    assert explicit_out.read_bytes() == default_out.read_bytes()
    assert main(["export", "openapi", "app.py", "--output", str(tmp_path / "o.json")]) == 0
