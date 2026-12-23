"""CloudEvents 1.0: validation, structured and binary modes, and the event relay."""

import asyncio
import json
from dataclasses import dataclass
from datetime import datetime, timezone

import pytest

from vector2.core.errors import StartupError
from vector2.events import cloudevents
from vector2.events.cloudevents import (
    STRUCTURED, CloudEventError, CloudEventRelay, build, from_binary, from_structured, to_binary, to_structured,
    validate,
)
from vector2.core.osfs import selector_loop_factory

FIXED = datetime(2026, 12, 22, 9, 30, tzinfo=timezone.utc)


def _event(**changes):
    event = {
        "specversion": "1.0", "id": "evt-1", "source": "/shop/orders", "type": "vector2.event.Placed",
        "time": FIXED.isoformat(), "datacontenttype": "application/json", "data": {"order_id": 7},
    }
    event.update(changes)
    return event


def test_build_makes_a_valid_envelope_with_defaults():
    event = build("vector2.event.Placed", "/shop", {"order_id": 7})
    assert event["specversion"] == "1.0"
    assert event["datacontenttype"] == "application/json"
    assert len(event["id"]) == 36
    assert validate(event) == event


def test_build_turns_bytes_into_base64_data():
    event = build("vector2.event.Photo", "/shop", b"\x00\x01", id="p1")
    assert event["data_base64"] == "AAE="
    assert event["datacontenttype"] == "application/octet-stream"
    assert "data" not in event


def test_validate_refuses_each_broken_rule():
    broken = [
        _event(specversion="0.3"),
        _event(id=""),
        _event(type=None),
        _event(source="/shop orders"),
        _event(time="2026-12-22T09:30:00"),
        _event(time="not a time"),
        _event(datacontenttype=""),
        _event(data_base64="AAE="),
        _event(Tenant="a"),
        _event(extra={"nested": 1}),
        _event(id="x" * 1025),
    ]
    broken.append({k: v for k, v in _event().items() if k != "data"} | {"data_base64": "!!!"})
    for event in broken:
        with pytest.raises(CloudEventError):
            validate(event)
    with pytest.raises(CloudEventError):
        validate(["not", "an", "object"])


def test_validate_accepts_extensions_with_simple_values():
    event = validate(_event(tenantid="acme", priority=2, urgent=True))
    assert event["tenantid"] == "acme"


def test_build_refuses_extensions_that_replace_an_attribute():
    with pytest.raises(CloudEventError):
        build("vector2.event.Placed", "/shop", {}, extensions={"type": "other"})


def test_size_limit_is_enforced():
    with pytest.raises(CloudEventError):
        build("vector2.event.Big", "/shop", {"text": "x" * 100}, max_bytes=50)


def test_structured_mode_round_trips():
    headers, body = to_structured(_event())
    assert headers == {"content-type": STRUCTURED}
    assert from_structured(body, "application/cloudevents+json; charset=utf-8") == _event()


def test_structured_mode_refuses_the_wrong_content_type_and_bad_json():
    _, body = to_structured(_event())
    with pytest.raises(CloudEventError):
        from_structured(body, "application/json")
    with pytest.raises(CloudEventError):
        from_structured(b"{not json", STRUCTURED)
    with pytest.raises(CloudEventError):
        from_structured(body, None)


def test_binary_mode_puts_attributes_in_headers_and_data_in_the_body():
    headers, body = to_binary(_event(subject="order/7", region="eu"))
    assert headers["ce-id"] == "evt-1"
    assert headers["ce-type"] == "vector2.event.Placed"
    assert headers["ce-specversion"] == "1.0"
    assert headers["ce-subject"] == "order/7"
    assert headers["ce-region"] == "eu"
    assert headers["content-type"] == "application/json"
    assert json.loads(body) == {"order_id": 7}
    received = from_binary({key.upper(): value for key, value in headers.items()}, body)
    assert received["data"] == {"order_id": 7}
    assert received["region"] == "eu"
    assert received["id"] == "evt-1"


def test_binary_mode_round_trips_bytes_and_text():
    headers, body = to_binary(build("vector2.event.Photo", "/shop", b"\x00\x01", id="p1"))
    assert from_binary(headers, body)["data_base64"] == "AAE="
    headers, body = to_binary(validate(_event(data="hello", datacontenttype="text/plain")))
    assert from_binary(headers, body)["data"] == "hello"


def test_binary_mode_refuses_missing_attributes_and_bad_bodies():
    with pytest.raises(CloudEventError):
        from_binary({"ce-specversion": "1.0", "ce-id": "1", "ce-type": "t"}, b"")
    with pytest.raises(CloudEventError):
        from_binary({"ce-specversion": "1.0", "ce-id": "1", "ce-source": "/s", "ce-type": "t",
                     "content-type": "application/json"}, b"{bad")


def test_binary_mode_ignores_a_data_header():
    event = from_binary({"ce-specversion": "1.0", "ce-id": "1", "ce-source": "/s", "ce-type": "t",
                         "ce-data": "spoof"}, b"")
    assert "data" not in event


@dataclass(frozen=True)
class Placed:
    order_id: int
    note: str = ""


def test_relay_wraps_a_published_event_with_its_stable_id():
    sent = []

    async def sink(headers, body):
        sent.append((headers, body))

    relay = CloudEventRelay(sink, source="/shop")
    asyncio.run(relay.send("0f8fad5b-d9cb-469f-a165-70867728950e", Placed(7, "rush")), loop_factory=selector_loop_factory())
    headers, body = sent[0]
    event = from_structured(body, headers["content-type"])
    assert event["id"] == "0f8fad5b-d9cb-469f-a165-70867728950e"
    assert event["type"] == "vector2.event.Placed"
    assert event["source"] == "/shop"
    assert event["data"] == {"order_id": 7, "note": "rush"}


def test_relay_binary_mode_uses_ce_headers():
    sent = []

    async def sink(headers, body):
        sent.append((headers, body))

    relay = CloudEventRelay(sink, source="/shop", mode="binary")
    asyncio.run(relay.send("abc", Placed(3)), loop_factory=selector_loop_factory())
    headers, _ = sent[0]
    assert headers["ce-type"] == "vector2.event.Placed"
    assert headers["ce-id"] == "abc"


def test_relay_refuses_bad_setup_and_non_events():
    async def sink(headers, body):
        return None

    def plain(headers, body):
        return None

    with pytest.raises(StartupError):
        CloudEventRelay(plain, source="/shop")
    with pytest.raises(StartupError):
        CloudEventRelay(sink, source="/shop", mode="xml")
    with pytest.raises(StartupError):
        CloudEventRelay(sink, source="/has space")
    relay = CloudEventRelay(sink, source="/shop")
    with pytest.raises(CloudEventError):
        asyncio.run(relay.send("abc", "not an event"), loop_factory=selector_loop_factory())


def test_relay_accepts_decoded_mapping_values():
    sent = []

    async def sink(headers, body):
        sent.append(body)

    relay = CloudEventRelay(sink, source="/shop")
    asyncio.run(relay.send("abc", {"order_id": 9}), loop_factory=selector_loop_factory())
    assert json.loads(sent[0])["data"] == {"order_id": 9}


def test_binary_booleans_use_the_canonical_text_and_non_ascii_is_refused():
    headers, _ = to_binary(_event(urgent=True, rush=False))
    assert headers["ce-urgent"] == "true"
    assert headers["ce-rush"] == "false"
    with pytest.raises(CloudEventError):
        to_binary(_event(region="café"))


def test_module_exposes_the_spec_version():
    assert cloudevents.SPECVERSION == "1.0"
