"""The address a bridge or the FTP client may connect to."""

import socket

from vector2.core.outbound import OutboundError, public_address


def checked_address(host: str, port: int, *, allow_private: bool) -> str:
    """With `allow_private` the name as given. Otherwise the checked address of a public host, so a
    second lookup cannot lead to another one. Blocking; run it in a thread."""
    if allow_private:
        return host
    try:
        return public_address(host, port, resolve=socket.getaddrinfo)
    except OutboundError as error:
        raise OutboundError(f"{error}. For a server of your own network pass allow_private=True") from error
