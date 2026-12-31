"""Compressed answers: the engine decides, the module `compression` does the work.
Needs the module installed."""

import gzip

import pytest

from vector2 import App, StartupError, query, unit
from conftest import TCP

try:
    from vector2 import compression
except ImportError:
    compression = None

installed = pytest.mark.skipif(compression is None, reason="needs the module compression installed")
USE = TCP + '[modules]\nuse = ["compression"]\n'


@unit
class Texts:
    @query(public=True)
    def small(self) -> str:
        return "a" * 10

    @query(public=True)
    def middle(self) -> str:
        return "a" * 5_000

    @query(public=True, etag=True)
    def large(self) -> str:
        # Above the size that is compressed on the network thread.
        return "a" * 200_000


@installed
@pytest.mark.parametrize("name, size", [("middle", 5_000), ("large", 200_000)])
@pytest.mark.parametrize("coding, unpack", [("gzip", gzip.decompress), ("zstd", None)])
async def test_an_answer_is_compressed_when_the_client_takes_it(serving, name, size, coding, unpack):
    async with serving(App(Texts, config=USE)) as (client, _):
        reply = await client.call("GET", f"/texts/{name}", None, {"accept-encoding": coding})
    assert reply.status == 200
    assert reply.headers["content-encoding"] == coding
    assert reply.headers["vary"] == "Accept-Encoding"
    assert int(reply.headers["content-length"]) == len(reply.body) < size
    if unpack is None:
        # Python has it since 3.14.
        unpack = pytest.importorskip("compression.zstd").decompress
    assert unpack(reply.body) == b'"' + b"a" * size + b'"'


@installed
async def test_brotli_wins_over_gzip(serving):
    async with serving(App(Texts, config=USE)) as (client, _):
        reply = await client.call("GET", "/texts/middle", None, {"accept-encoding": "gzip, br"})
    assert reply.headers["content-encoding"] == "br"
    assert len(reply.body) < 200


@installed
@pytest.mark.parametrize("path, accept", [
    ("/texts/small", "gzip"),
    ("/texts/middle", "gzip;q=0"),
    ("/texts/middle", "deflate"),
    ("/texts/middle", None),
])
async def test_the_answer_stays_as_it_is_and_still_varies(serving, path, accept):
    headers = {} if accept is None else {"accept-encoding": accept}
    async with serving(App(Texts, config=USE)) as (client, _):
        reply = await client.call("GET", path, None, headers)
    assert "content-encoding" not in reply.headers
    assert reply.headers["vary"] == "Accept-Encoding"
    assert reply.json.startswith("aaaa")


@installed
async def test_a_client_that_refuses_the_plain_body_gets_a_small_one_compressed(serving):
    async with serving(App(Texts, config=USE)) as (client, _):
        reply = await client.call("GET", "/texts/small", None, {"accept-encoding": "gzip, identity;q=0"})
    assert gzip.decompress(reply.body) == b'"aaaaaaaaaa"'


@installed
async def test_the_etag_is_weak_and_still_matches(serving):
    async with serving(App(Texts, config=USE)) as (client, _):
        first = await client.call("GET", "/texts/large", None, {"accept-encoding": "gzip"})
        tag = first.headers["etag"]
        again = await client.call("GET", "/texts/large", None, {"accept-encoding": "gzip", "if-none-match": tag})
    assert tag.startswith('W/"')
    assert again.status == 304
    assert again.body == b""


@installed
async def test_the_settings_choose_the_codings_and_the_smallest_size(serving):
    config = USE + '[compression]\ncodings = ["gzip"]\nthreshold = 4\n'
    async with serving(App(Texts, config=config)) as (client, _):
        reply = await client.call("GET", "/texts/small", None, {"accept-encoding": "zstd, gzip"})
    # Ten letters grow when compressed, so they go out as they are.
    assert "content-encoding" not in reply.headers
    async with serving(App(Texts, config=config)) as (client, _):
        reply = await client.call("GET", "/texts/middle", None, {"accept-encoding": "zstd, gzip"})
    assert reply.headers["content-encoding"] == "gzip"


@pytest.mark.skipif(compression is not None, reason="the module compression is installed")
def test_the_section_without_the_module_says_what_to_add():
    with pytest.raises(StartupError, match="vector2 install compression"):
        App(Texts, config=TCP + "[compression]\nthreshold = 10\n")


def test_a_wrong_coding_stops_the_start():
    with pytest.raises(StartupError, match="codings"):
        App(Texts, config=TCP + '[compression]\ncodings = ["lz4"]\n')
