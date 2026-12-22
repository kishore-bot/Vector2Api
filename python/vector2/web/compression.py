"""Response compression: pick a coding the client accepts, and skip what gains nothing.

Codings in preference order: zstd, br, gzip. Brotli needs the optional `brotli`
package. zstd comes from the standard library module `compression.zstd`.
"""

import gzip
import importlib
from collections.abc import Iterable, Mapping

from vector2.core.errors import Invalid

ORDER = ("zstd", "br", "gzip")

# Types that are already compressed, or that gain nothing from it.
_NO_GAIN_PREFIXES = ("image/", "video/", "audio/")
_NO_GAIN_TYPES = frozenset({
    "application/zip", "application/gzip", "application/x-gzip", "application/zstd",
    "application/x-7z-compressed", "application/x-rar-compressed", "application/x-bzip2",
    "application/x-xz", "application/pdf", "font/woff2", "font/woff",
})
_SVG = "image/svg+xml"


def available() -> tuple[str, ...]:
    """The codings this Python can write, in preference order."""
    found = []
    for coding in ORDER:
        if coding == "gzip":
            found.append(coding)
        elif coding == "zstd" and _has("compression.zstd"):
            found.append(coding)
        elif coding == "br" and _has("brotli"):
            found.append(coding)
    return tuple(found)


def _has(module: str) -> bool:
    try:
        importlib.import_module(module)
    except ImportError:
        return False
    return True


def negotiate(accept: str | None, offered: Iterable[str] = ORDER) -> str | None:
    """The coding with the highest quality the client accepts. Ties go to the
    earlier coding in `offered`. `q=0` refuses a coding. `*` covers the rest."""
    weights: dict[str, float] = {}
    for item in (accept or "").split(","):
        pieces = item.split(";")
        coding = pieces[0].strip().lower()
        if not coding:
            continue
        quality = 1.0
        for parameter in pieces[1:]:
            name, _, value = parameter.partition("=")
            if name.strip().lower() == "q":
                try:
                    quality = float(value)
                except ValueError:
                    quality = 0.0
                if not 0.0 <= quality <= 1.0:
                    quality = 0.0
        weights[coding] = max(weights.get(coding, 0.0), quality)
    wildcard = weights.get("*", 0.0)
    best, best_quality = None, 0.0
    for coding in offered:
        quality = weights.get(coding, wildcard if "*" in weights else 0.0)
        if quality > best_quality:
            best, best_quality = coding, quality
    return best


def should_compress(content_type: str | None, size: int, threshold: int, *, encoded: bool) -> bool:
    """False when the body is already encoded, small, or of a type that gains nothing."""
    if encoded or size < threshold:
        return False
    if content_type is None:
        return True
    kind = content_type.split(";", 1)[0].strip().lower()
    if kind == _SVG:
        return True
    if kind.startswith(_NO_GAIN_PREFIXES) or kind in _NO_GAIN_TYPES:
        return False
    return True


def encode(body: bytes, coding: str) -> bytes:
    """Compress `body` with `coding`. The output does not depend on the time."""
    if coding == "gzip":
        return gzip.compress(body, compresslevel=6, mtime=0)
    if coding == "zstd":
        if not _has("compression.zstd"):
            raise Invalid(f"zstd is not available in this Python. Use one of {', '.join(available())}")
        from compression import zstd

        return zstd.compress(body)
    if coding == "br":
        if not _has("brotli"):
            raise Invalid("brotli is not installed. Use gzip or zstd")
        import brotli

        return brotli.compress(body)
    raise Invalid(f"there is no coding {coding!r}")


def vary(existing: str | None) -> str:
    """The Vary header with Accept-Encoding added once."""
    names = [part.strip() for part in (existing or "").split(",") if part.strip()]
    if not any(name.lower() in ("accept-encoding", "*") for name in names):
        names.append("Accept-Encoding")
    return ", ".join(names)


def _header(headers: Mapping[str, str], name: str) -> str | None:
    """A header value, whatever the case of its name."""
    wanted = name.lower()
    return next((value for key, value in headers.items() if key.lower() == wanted), None)


def compress_response(body: bytes, headers: Mapping[str, str], accept: str | None,
                      threshold: int, offered: Iterable[str] | None = None) -> tuple[bytes, dict[str, str]]:
    """Return the body and headers to send. Unchanged when no coding applies.
    Header names are matched in any case."""
    encoded = _header(headers, "Content-Encoding") is not None
    chosen = negotiate(accept, tuple(offered) if offered is not None else available())
    out = dict(headers)
    out["Vary"] = vary(_header(headers, "Vary"))
    for key in [k for k in out if k.lower() == "vary" and k != "Vary"]:
        del out[key]
    if chosen is None or not should_compress(_header(headers, "Content-Type"), len(body), threshold,
                                             encoded=encoded):
        return body, out
    out["Content-Encoding"] = chosen
    for key in [k for k in out if k.lower() == "content-length"]:
        del out[key]
    return encode(body, chosen), out


def respond(settings, body: bytes, headers: Mapping[str, str], accept: str | None) -> tuple[bytes, dict[str, str]]:
    """`compress_response` with the choices of a `CompressionSettings`: off when
    `enabled` is false, and only the codings it lists, in its order."""
    if not settings.enabled:
        return body, dict(headers)
    usable = [coding for coding in settings.codings if coding in available()]
    return compress_response(body, headers, accept, settings.threshold, usable)
