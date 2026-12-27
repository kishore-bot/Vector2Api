"""Files of a tenant from Python, on local disk. Needs the module `local` installed
and VECTOR2_TEST_STORAGE set; otherwise it is skipped."""

import os
from dataclasses import dataclass

import pytest

if not os.environ.get("VECTOR2_TEST_STORAGE"):
    pytest.skip("VECTOR2_TEST_STORAGE is not set", allow_module_level=True)

from vector2 import App, Caller, command, unit  # noqa: E402
from vector2.storage import FileRef, Storage  # noqa: E402
from conftest import TCP  # noqa: E402

TOKENS = {"a": Caller("one", "ann")}
CONFIG = TCP + '[modules]\nuse = ["local"]\n[storage]\nkind = "local"\n'
TEXT = b"0123456789" * 20_000


@dataclass
class Seen:
    whole: bool
    part: str
    size: int
    type: str
    etag: bool
    names: list[str]
    missing: str


@unit
class Files:
    files: Storage

    @command
    async def run(self) -> Seen:
        ref = await self.files.put("a/big.txt", TEXT)
        await self.files.put("a/small.csv", b"x")
        whole = b"".join([piece async for piece in self.files.open(ref)])
        part = b"".join([piece async for piece in self.files.open(ref, start=5, end=8)])
        # More than one tenant may hold open at once: each early end gives its place back.
        for _ in range(40):
            async for _piece in self.files.open(ref):
                break
        info = await self.files.info(ref)
        names = sorted(one.path for one in await self.files.list_files("a"))
        missing = ""
        try:
            async for _piece in self.files.open(FileRef("a/none")):
                pass
        except Exception as error:
            missing = type(error).__name__
        return Seen(whole == TEXT, part.decode(), info.size, info.type, bool(info.etag), names, missing)


async def test_open_range_early_end_info_and_list(serving):
    # The files go to .vector/files beside this test; a second run writes them again.
    async with serving(App(Files, tokens=TOKENS, config=CONFIG)) as (client, _):
        reply = await client.call("POST", "/files/run", headers=client.bearer("a"))
    assert reply.status == 200, reply.body
    assert reply.json == {
        "whole": True,
        "part": "567",
        "size": len(TEXT),
        "type": "text/plain",
        "etag": True,
        "names": ["a/big.txt", "a/small.csv"],
        "missing": "NotFound",
    }
