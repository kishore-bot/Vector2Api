"""Response compression: Accept-Encoding negotiation, skip rules, Vary."""

import gzip

import pytest

from vector2.core.errors import Invalid
from vector2.web import compression


@pytest.mark.parametrize("accept, expected", [
    ("gzip", "gzip"),
    ("gzip;q=0", None),
    ("gzip;q=0, identity", None),
    ("br;q=0.5, gzip;q=0.9", "gzip"),
    ("gzip;q=abc", None),
    ("gzip;q=2", None),
    ("*;q=0.5", "gzip"),
    ("", None),
    (None, None),
])
def test_negotiation_follows_quality_values(accept, expected):
    assert compression.negotiate(accept, ("gzip",)) == expected


def test_a_tie_goes_to_the_first_coding_we_offer():
    assert compression.negotiate("gzip, zstd", ("zstd", "gzip")) == "zstd"


def test_a_coding_that_we_do_not_offer_is_never_chosen():
    assert compression.negotiate("deflate, compress", ("zstd", "br", "gzip")) is None


def test_already_encoded_small_or_incompressible_bodies_are_skipped():
    assert not compression.should_compress("text/html", 5000, 1024, encoded=True)
    assert not compression.should_compress("text/html", 100, 1024, encoded=False)
    assert not compression.should_compress("image/png", 5000, 1024, encoded=False)
    assert not compression.should_compress("video/mp4; codecs=x", 5000, 1024, encoded=False)
    assert not compression.should_compress("application/zip", 5000, 1024, encoded=False)
    assert not compression.should_compress("font/woff2", 5000, 1024, encoded=False)
    assert not compression.should_compress("application/pdf", 5000, 1024, encoded=False)


def test_text_and_svg_are_compressed():
    assert compression.should_compress("text/html; charset=utf-8", 5000, 1024, encoded=False)
    assert compression.should_compress("image/svg+xml", 5000, 1024, encoded=False)
    assert compression.should_compress(None, 5000, 1024, encoded=False)


def test_gzip_output_is_deterministic_and_round_trips():
    body = b"hello " * 1000
    first = compression.encode(body, "gzip")
    assert first == compression.encode(body, "gzip")
    assert gzip.decompress(first) == body


def test_an_unknown_coding_is_refused():
    with pytest.raises(Invalid):
        compression.encode(b"x", "deflate")


def test_a_compressed_response_sets_headers_and_drops_length():
    body = b"a" * 4096
    out, headers = compression.compress_response(
        body, {"Content-Type": "text/plain", "Content-Length": "4096"}, "gzip", 1024, ("gzip",))
    assert headers["Content-Encoding"] == "gzip"
    assert headers["Vary"] == "Accept-Encoding"
    assert "Content-Length" not in headers
    assert gzip.decompress(out) == body


def test_a_small_response_is_unchanged_but_still_varies():
    out, headers = compression.compress_response(
        b"tiny", {"Content-Type": "text/plain", "Vary": "Origin"}, "gzip", 1024, ("gzip",))
    assert out == b"tiny"
    assert "Content-Encoding" not in headers
    assert headers["Vary"] == "Origin, Accept-Encoding"


def test_vary_is_not_repeated():
    assert compression.vary("Accept-Encoding") == "Accept-Encoding"
    assert compression.vary("accept-encoding, origin") == "accept-encoding, origin"


def test_an_already_encoded_response_is_not_encoded_twice():
    out, headers = compression.compress_response(
        b"a" * 4096, {"Content-Type": "text/plain", "Content-Encoding": "br"}, "gzip", 1024, ("gzip",))
    assert out == b"a" * 4096
    assert headers["Content-Encoding"] == "br"


def test_header_names_are_matched_in_any_case():
    out, headers = compression.compress_response(
        b"a" * 4096, {"content-type": "image/png"}, "gzip", 1024, ("gzip",))
    assert out == b"a" * 4096 and "Content-Encoding" not in headers
    assert headers["Vary"] == "Accept-Encoding"


def test_an_encoded_header_in_lower_case_is_respected():
    out, headers = compression.compress_response(
        b"a" * 4096, {"content-encoding": "br", "content-type": "text/plain"}, "gzip", 1024, ("gzip",))
    assert out == b"a" * 4096 and headers["content-encoding"] == "br"


def test_settings_can_turn_compression_off():
    from vector2.web.settings import CompressionSettings

    off = CompressionSettings(enabled=False)
    out, headers = compression.respond(off, b"a" * 4096, {"Content-Type": "text/plain"}, "gzip")
    assert out == b"a" * 4096 and "Content-Encoding" not in headers


def test_settings_choose_only_the_listed_codings_in_their_order():
    from vector2.web.settings import CompressionSettings

    only_gzip = CompressionSettings(codings=["gzip"], threshold=10)
    out, headers = compression.respond(only_gzip, b"a" * 4096, {"Content-Type": "text/plain"}, "zstd, gzip")
    assert headers["Content-Encoding"] == "gzip"
    none_listed = CompressionSettings(codings=["br"], threshold=10)
    out, headers = compression.respond(none_listed, b"a" * 4096, {"Content-Type": "text/plain"}, "gzip")
    assert "Content-Encoding" not in headers or headers["Content-Encoding"] == "br"
