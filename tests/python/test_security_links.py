"""Signed links and share links under attack: another file, tenant, time, kind or method.
Needs the modules `files` and `local` installed and VECTOR2_TEST_STORAGE set; otherwise it
is skipped."""

import os
import re
import subprocess
import sys
import time

import pytest

if not os.environ.get("VECTOR2_TEST_STORAGE"):
    pytest.skip("VECTOR2_TEST_STORAGE is not set", allow_module_level=True)

from vector2 import Caller, command, query, unit  # noqa: E402
from vector2.storage import Storage  # noqa: E402
from conftest import TCP, file_app  # noqa: E402

RUN = os.getpid()
TOKENS = {
    "ann": Caller(f"link-a-{RUN}", "ann", ["files:share"]),
    "eve": Caller(f"link-b-{RUN}", "eve", ["files:share"]),
    "bob": Caller(f"link-a-{RUN}", "bob", []),
}
CONFIG = TCP + '[modules]\nuse = ["files", "local"]\n[storage]\nkind = "local"\n'


@unit(path="/s")
class Links:
    files: Storage

    @command(path="/make")
    async def make(self) -> None:
        await self.files.put("a.txt", b"one")
        await self.files.put("b.txt", b"two")

    @query(path="/read")
    async def read(self, path: str, seconds: int = 60) -> str:
        return await self.files.signed_url(await self.ref(path), seconds)

    @query(path="/share")
    async def share(self, path: str, seconds: int = 60) -> str:
        return await self.files.share_link(await self.ref(path), seconds)

    async def ref(self, path: str):
        return next(ref for ref in await self.files.list_files("") if ref.path == path)


async def test_a_link_serves_its_one_file_for_its_time(serving, tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    secrets = [sys.executable, "-m", "vector2", "secrets"]
    for words, given in ((["init"], None), (["set", "storage.signing_key"], "k" * 40)):
        subprocess.run([*secrets, *words, "--flavor", "dev"], check=True, text=True, input=given, capture_output=True)
    async with serving(file_app(tmp_path, CONFIG, Links, tokens=TOKENS)) as (client, _):
        async def call(method, path, token=None):
            return await client.call(method, path, None, client.bearer(token) if token else {})

        assert (await call("POST", "/s/make", "ann")).status == 200
        for token in ["ann", "eve"]:
            await call("POST", "/s/make", token)
        read = (await call("GET", "/s/read?path=a.txt", "ann")).json
        share = (await call("GET", "/s/share?path=a.txt", "ann")).json
        theirs = (await call("GET", "/s/share?path=a.txt", "eve")).json
        assert (await call("GET", read)).body == b"one"
        assert (await call("GET", share)).body == b"one"
        assert (await call("GET", "/s/share?path=a.txt", "bob")).status == 403

        folder = re.search(r"t=([0-9a-f]+)", theirs).group(1)
        changed = [
            read.replace("p=a.txt", "p=b.txt"),
            read.replace("p=a.txt", "p=a.txt%00"),
            read.replace("p=a.txt", "p=..%2fa.txt"),
            re.sub(r"t=[0-9a-f]+", f"t={folder}", read),
            re.sub(r"e=\d+", "e=999999999999", read),
            re.sub(r"s=(.)", lambda found: "s=0" if found[1] != "0" else "s=1", read),
            read + "&x=1",
            read.replace("?", "?p=b.txt&"),
            read.replace("/files?", "/files/share?"),
            share.replace("/files/share?", "/files?"),
            share.replace("&m=read", "&m=write"),
            read.split("&s=")[0],
        ]
        for link in changed:
            reply = await call("GET", link)
            assert reply.status in (403, 404, 422) and reply.body not in (b"one", b"two"), (link, reply.status, reply.body)
        # The link is for reading: no other method does anything with it.
        for method in ["PUT", "DELETE", "POST"]:
            assert (await call(method, read)).status in (404, 405), method
        assert (await call("GET", read)).body == b"one"

        short = (await call("GET", "/s/read?path=a.txt&seconds=1", "ann")).json
        time.sleep(2)
        assert (await call("GET", short)).status == 403
        for seconds in [0, -1, 10**12]:
            assert (await call("GET", f"/s/read?path=a.txt&seconds={seconds}", "ann")).status == 422, seconds
