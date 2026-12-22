"""Metrics text and who may read `/metrics`."""

import math

import pytest

from vector2.web import metrics
from vector2.web.metrics import Sample, allowed, escape, render, runtime_samples


def test_labels_are_escaped():
    assert escape('a"b\\c\nd') == 'a\\"b\\\\c\\nd'


def test_help_and_type_are_written_once_per_name():
    text = render([
        Sample("vector_x_total", "counter", "Things.", 1, {"route": "/a"}),
        Sample("vector_x_total", "counter", "Things.", 2, {"route": "/b"}),
    ])
    assert text.count("# HELP vector_x_total") == 1
    assert text.count("# TYPE vector_x_total counter") == 1
    assert 'vector_x_total{route="/a"} 1\n' in text
    assert 'vector_x_total{route="/b"} 2\n' in text


def test_a_label_value_cannot_break_the_line():
    text = render([Sample("vector_y", "gauge", "Y.", 1, {"name": 'x"} 9\nvector_fake 1'})])
    lines = [line for line in text.splitlines() if line and not line.startswith("#")]
    assert lines == ['vector_y{name="x\\"} 9\\nvector_fake 1"} 1']


def test_special_numbers_are_written_as_prometheus_expects():
    text = render([Sample("a", "gauge", "h", math.nan), Sample("b", "gauge", "h", math.inf),
                   Sample("c", "gauge", "h", 2.5)])
    assert "a NaN" in text and "b +Inf" in text and "c 2.5" in text


def test_a_bad_metric_or_label_name_is_refused():
    with pytest.raises(ValueError):
        render([Sample("bad name", "gauge", "h", 1)])
    with pytest.raises(ValueError):
        render([Sample("ok", "gauge", "h", 1, {"bad-label": "x"})])
    with pytest.raises(ValueError):
        render([Sample("ok", "histogram", "h", 1)])


def test_help_text_with_a_newline_stays_on_one_line():
    text = render([Sample("z", "gauge", "one\ntwo", 1)])
    assert "# HELP z one\\ntwo" in text


def test_runtime_counters_come_from_the_server_stats():
    stats = {"in_flight": 2, "served": 10, "shed": 1, "cancelled": 0, "refused_connections": 4}
    text = render(runtime_samples(stats))
    assert "vector_requests_served_total 10" in text
    assert "# TYPE vector_requests_in_flight gauge" in text
    assert "vector_connections_refused_total 4" in text


def test_the_content_type_is_the_prometheus_text_type():
    assert metrics.CONTENT_TYPE.startswith("text/plain; version=0.0.4")


DEFAULT = ["127.0.0.1/32", "::1/128"]


def test_loopback_may_read_metrics_by_default():
    assert allowed("127.0.0.1", DEFAULT)
    assert allowed("::1", DEFAULT)
    assert allowed("::ffff:127.0.0.1", DEFAULT)


@pytest.mark.parametrize("remote", ["10.1.2.3", "203.0.113.7", "::ffff:10.1.2.3", "2001:db8::5", "", None, "not-an-ip"])
def test_other_clients_are_refused_by_default(remote):
    assert not allowed(remote, DEFAULT)


def test_a_zone_suffix_is_ignored_when_matching():
    assert allowed("fe80::1%eth0", ["fe80::/10"])


def test_a_private_network_can_be_allowed_explicitly():
    assert allowed("10.1.2.3", ["10.0.0.0/8"])
