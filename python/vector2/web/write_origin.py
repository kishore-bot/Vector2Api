"""Which websites may send the session cookie with a request that writes."""

from vector2.core.reply import Request


class WriteOrigins:
    """The rule of the login cookie, for `[session]`: a request that may write needs exactly one
    `Origin`, of this server or of `[cors] origins`. `*` names no website, so it passes none."""

    def __init__(self, listed: frozenset[str]):
        self._listed = listed

    def refuses(self, request: Request) -> bool:
        if request.method in ("GET", "HEAD"):
            return False
        found = [value for name, value in request.headers if name == b"origin"]
        if len(found) != 1:
            return True
        origin = found[0].decode("latin-1").lower()
        if origin != "*" and origin in self._listed:
            return False
        host = request.header("host")
        if host and origin == f"https://{host.lower().removesuffix(':443')}":
            return False
        # HTTP/2 and HTTP/3 send no Host header. A browser says here that the page is of
        # this server, and a script of a page cannot set this header.
        return request.header("sec-fetch-site") != "same-origin"
