"""Metrics in the Prometheus text format (version 0.0.4), and who may read them."""

import ipaddress
import re
from collections.abc import Iterable, Mapping
from dataclasses import dataclass, field

CONTENT_TYPE = "text/plain; version=0.0.4; charset=utf-8"
_NAME = re.compile(r"[a-zA-Z_:][a-zA-Z0-9_:]*")
_LABEL = re.compile(r"[a-zA-Z_][a-zA-Z0-9_]*")
_KINDS = ("counter", "gauge")

# Runtime counters from `Server.stats()`, with their meaning.
RUNTIME = {
    "served": ("counter", "vector_requests_served_total", "Requests answered."),
    "shed": ("counter", "vector_requests_shed_total", "Requests refused because the server was full."),
    "cancelled": ("counter", "vector_requests_cancelled_total", "Requests cut off during shutdown."),
    "refused_connections": ("counter", "vector_connections_refused_total", "Connections refused at the limit."),
    "in_flight": ("gauge", "vector_requests_in_flight", "Requests running now."),
}


@dataclass(frozen=True, slots=True)
class Sample:
    name: str
    kind: str
    help: str
    value: float
    labels: Mapping[str, str] = field(default_factory=dict)


def escape(value: str) -> str:
    """Escape a label value: backslash, double quote and newline."""
    return value.replace("\\", "\\\\").replace('"', '\\"').replace("\n", "\\n")


def render(samples: Iterable[Sample]) -> str:
    """The text for a scrape. HELP and TYPE are written once per metric name."""
    lines: list[str] = []
    seen: set[str] = set()
    for sample in samples:
        if not _NAME.fullmatch(sample.name) or sample.kind not in _KINDS:
            raise ValueError(f"bad metric {sample.name!r}")
        if sample.name not in seen:
            seen.add(sample.name)
            lines.append(f"# HELP {sample.name} {_help(sample.help)}")
            lines.append(f"# TYPE {sample.name} {sample.kind}")
        labels = ""
        if sample.labels:
            for key in sample.labels:
                if not _LABEL.fullmatch(key):
                    raise ValueError(f"bad label {key!r}")
            labels = "{" + ",".join(f'{k}="{escape(v)}"' for k, v in sorted(sample.labels.items())) + "}"
        lines.append(f"{sample.name}{labels} {_number(sample.value)}")
    return "\n".join(lines) + "\n"


def _help(text: str) -> str:
    return text.replace("\\", "\\\\").replace("\n", "\\n")


def _number(value: float) -> str:
    if isinstance(value, float) and value != value:
        return "NaN"
    if value == float("inf"):
        return "+Inf"
    if value == float("-inf"):
        return "-Inf"
    return str(int(value)) if float(value).is_integer() else repr(float(value))


def runtime_samples(stats: Mapping[str, int]) -> list[Sample]:
    """Samples from the counters of `Server.stats()` (as a dict). Unknown keys are skipped."""
    return [Sample(name, kind, text, float(stats[key]))
            for key, (kind, name, text) in RUNTIME.items() if key in stats]


def allowed(remote: str | None, networks: Iterable[str]) -> bool:
    """True when the client address is inside one of `networks` (CIDR text).
    An IPv4-mapped IPv6 address counts as its IPv4 address. Unknown addresses are refused."""
    if not remote:
        return False
    try:
        address = ipaddress.ip_address(remote.split("%", 1)[0])
    except ValueError:
        return False
    if isinstance(address, ipaddress.IPv6Address) and address.ipv4_mapped is not None:
        address = address.ipv4_mapped
    return any(address in ipaddress.ip_network(net, strict=False) for net in networks)
