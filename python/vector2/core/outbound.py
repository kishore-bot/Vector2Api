"""Which address a call to another server may connect to, for the HTTP client and the file bridges."""

import ipaddress
import socket
from collections.abc import Callable

from vector2.core.errors import VectorError

Resolver = Callable[..., list]


class OutboundError(VectorError):
    """The outside call failed, or its answer broke a rule."""

    status = 502
    code = "E_OUTBOUND"


# NAT64 (RFC 6052): a gateway turns these into the IPv4 address in the last 32 bits.
_NAT64 = ipaddress.ip_network("64:ff9b::/96")
# Deprecated ranges that `is_global` still counts as public: IPv4-compatible and site-local.
_OLD = (ipaddress.ip_network("::/96"), ipaddress.ip_network("fec0::/10"))


def _address(text: str) -> ipaddress.IPv4Address | ipaddress.IPv6Address:
    address = ipaddress.ip_address(text.split("%", 1)[0])
    if isinstance(address, ipaddress.IPv6Address) and address.ipv4_mapped is not None:
        return address.ipv4_mapped
    if isinstance(address, ipaddress.IPv6Address) and address in _NAT64:
        return ipaddress.IPv4Address(int(address) & 0xFFFFFFFF)
    return address


def public_address(host: str, port: int, *, allow_private: bool = False,
                   resolve: Resolver = socket.getaddrinfo) -> str:
    """The address of `host` to connect to. Raises OutboundError when the name is not found,
    or when any of its addresses is not public."""
    try:
        infos = resolve(host, port, type=socket.SOCK_STREAM)
    except (OSError, UnicodeError) as error:  # UnicodeError: a name that IDNA cannot encode
        raise OutboundError(f"Cannot find {host}") from error
    addresses = []
    for info in infos:
        text = info[4][0]
        address = _address(text)
        if not allow_private and (not address.is_global or any(address in old for old in _OLD)):
            raise OutboundError(f"{host} is a private address, and calls to it are refused")
        addresses.append(text.split("%", 1)[0])
    if not addresses:
        raise OutboundError(f"Cannot find {host}")
    return addresses[0]
