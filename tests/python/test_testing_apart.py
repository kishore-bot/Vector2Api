"""Under the test client, the files of `local` storage and the keys of `[cache]`
are the run's own: nothing of the app is read, changed or removed."""

import contextlib
import fnmatch
import socketserver
import tempfile
import threading
from pathlib import Path

from vector2 import App, Caller, Rate, command, query, unit
from vector2.storage import Storage
from vector2.testing import Client

from conftest import TCP, file_app

ANN = Caller("acme", "ann", ["x"])


@unit(path="/f")
class Files:
    files: Storage

    @query(path="/all", allow="x")
    async def every(self, caller: Caller) -> list[str]:
        return [one.path for one in await self.files.list_files("")]

    @command(path="/new", allow="x")
    async def new(self, caller: Caller) -> None:
        await self.files.put("new.txt", b"of the test")

    @query(path="/counted", public=True, rate=Rate(100, per="minute"))
    async def counted(self) -> int:
        return 1


def places() -> set[Path]:
    return set(Path(tempfile.gettempdir()).glob("v2-test-files-*"))


def files_of(folder: Path) -> dict[str, bytes]:
    return {str(one.relative_to(folder)): one.read_bytes() for one in folder.rglob("*") if one.is_file()}


async def test_the_files_of_the_app_are_not_seen_or_touched(tmp_path, serving):
    config = TCP + '[modules]\nuse = ["testing", "local"]\n[storage]\nkind = "local"\n'
    app = file_app(tmp_path, config, Files, tokens={"a": ANN})
    # A file that the app itself stored.
    async with serving(app) as (http, _):
        assert (await http.call("POST", "/f/new", headers=http.bearer("a"))).status in (200, 204)
    real = files_of(tmp_path / ".vector" / "files")
    assert list(real.values()) == [b"of the test"]
    before = places()
    async with Client(app) as client:
        assert await client.call(Files.every, caller=ANN) == []
        await client.call(Files.new, caller=ANN)
        assert await client.call(Files.every, caller=ANN) == ["new.txt"]
        assert len(places() - before) == 1
        assert files_of(tmp_path / ".vector" / "files") == real
    assert places() == before, "the folder of the run is removed"
    assert files_of(tmp_path / ".vector" / "files") == real


class Redis(socketserver.ThreadingTCPServer):
    """Just enough of a server: it remembers the keys that are written."""

    daemon_threads = True

    def __init__(self, keys: list[str]):
        super().__init__(("127.0.0.1", 0), Said)
        self.keys, self.said = set(keys), []


class Said(socketserver.StreamRequestHandler):
    def handle(self):
        while line := self.rfile.readline():
            words = []
            for _ in range(int(line[1:])):
                size = int(self.rfile.readline()[1:])
                words.append(self.rfile.read(size + 2)[:-2].decode(errors="replace"))
            self.wfile.write(self.answer(words))

    def answer(self, words: list[str]) -> bytes:
        server, name = self.server, words[0].upper()
        server.said.append(words)
        if name == "SCAN":
            pattern = words[words.index("MATCH") + 1]
            found = [key for key in sorted(server.keys) if fnmatch.fnmatchcase(key, pattern)]
            listed = "".join(f"${len(key)}\r\n{key}\r\n" for key in found)
            return f"*2\r\n$1\r\n0\r\n*{len(found)}\r\n{listed}".encode()
        if name == "DEL":
            server.keys.difference_update(words[1:])
            return f":{len(words) - 1}\r\n".encode()
        written = [word for word in words[1:] if word.startswith("shop")]
        if written:
            server.keys.update(written)
            return b"-ERR not known here\r\n"
        return b"+OK\r\n"


@contextlib.contextmanager
def redis(*keys: str):
    server = Redis(list(keys))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        yield server
    finally:
        server.shutdown()
        server.server_close()


async def test_the_keys_of_the_shared_server_are_the_runs_own(tmp_path):
    kept = {"shop:dev:rate", "shop-test-0123456789abcdef:dev:rate", "other:key"}
    with redis(*kept) as server:
        config = TCP + (
            '[modules]\nuse = ["testing", "local"]\n[storage]\nkind = "local"\n[limits]\nrates = "redis"\n'
            f'[cache]\nkind = "redis"\nurl = "redis://127.0.0.1:{server.server_address[1]}"\nprefix = "shop"\n'
        )
        async with Client(file_app(tmp_path, config, Files, tokens={"a": ANN})) as client:
            assert (await client.get("/f/counted")).status == 200
            made = server.keys - kept
        assert made and all(key.startswith("shop-test-") for key in made), (made, server.said)
        assert server.keys == kept, "only what the run made is removed"
