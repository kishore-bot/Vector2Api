"""P55 proof: our CloudEvents 1.0 envelopes interoperate with the official `cloudevents` SDK.

Runs in the `proof` extra (cloudevents 2.2.0). Skips when the SDK is not installed.
Structured mode (application/cloudevents+json) and binary mode (ce-* headers) both ways.
"""

import json
from datetime import UTC, datetime

import pytest

pytest.importorskip("cloudevents", reason="install the proof extra for the official SDK")

# cloudevents 2.x keeps the v1 HTTP binding under cloudevents.v1.http.
from cloudevents.v1.http import CloudEvent, from_http  # noqa: E402
from cloudevents.v1.http import to_binary as official_binary  # noqa: E402
from cloudevents.v1.http import to_structured as official_structured  # noqa: E402

from vector2.events.cloudevents import build, from_binary, from_structured, to_binary, to_structured  # noqa: E402

WHEN = datetime(2026, 12, 22, 10, 30, tzinfo=UTC)


def _envelope():
    return build("com.example.order.created", "https://shop.example/orders", {"number": 7, "items": ["a", "b"]},
                 id="evt-p55-1", subject="orders/7", time=WHEN, extensions={"tenant": "acme"})


def test_our_structured_envelope_is_read_by_the_official_sdk():
    headers, body = to_structured(_envelope())
    event = from_http(headers, body)
    assert event["specversion"] == "1.0"
    assert event["id"] == "evt-p55-1"
    assert event["source"] == "https://shop.example/orders"
    assert event["type"] == "com.example.order.created"
    assert event["subject"] == "orders/7"
    assert event["tenant"] == "acme"
    assert event.data == {"number": 7, "items": ["a", "b"]}


def test_our_binary_envelope_is_read_by_the_official_sdk():
    headers, body = to_binary(_envelope())
    assert all(name.startswith("ce-") or name == "content-type" for name in headers), headers
    event = from_http(headers, body)
    assert event["id"] == "evt-p55-1"
    assert event["type"] == "com.example.order.created"
    assert event["tenant"] == "acme"
    assert event.data == {"number": 7, "items": ["a", "b"]}


# The SDK 2.2 marks its v1 helpers deprecated (pointing at a module it does not ship); the wire format is unchanged.
@pytest.mark.filterwarnings("ignore::DeprecationWarning")
def test_the_official_sdk_structured_event_is_read_by_our_parser():
    attributes = {"type": "com.example.ping", "source": "https://svc.example/ping", "id": "sdk-1",
                  "time": WHEN.isoformat()}
    headers, body = official_structured(CloudEvent(attributes, {"pong": True}))
    event = from_structured(body, headers["content-type"])
    assert event["id"] == "sdk-1"
    assert event["type"] == "com.example.ping"
    assert event["data"] == {"pong": True}


@pytest.mark.filterwarnings("ignore::DeprecationWarning")
def test_the_official_sdk_binary_event_is_read_by_our_parser():
    attributes = {"type": "com.example.ping", "source": "https://svc.example/ping", "id": "sdk-2",
                  "datacontenttype": "application/json"}
    headers, body = official_binary(CloudEvent(attributes, {"pong": 1}))
    event = from_binary(headers, body)
    assert event["id"] == "sdk-2"
    assert event["type"] == "com.example.ping"
    assert json.loads(json.dumps(event["data"])) == {"pong": 1}


def test_the_official_sdk_validates_the_json_form_of_our_envelope():
    headers, body = to_structured(_envelope())
    attributes = json.loads(body)
    event = CloudEvent({k: v for k, v in attributes.items() if k != "data"}, attributes["data"])
    assert event["id"] == "evt-p55-1"
    assert "data" in attributes
