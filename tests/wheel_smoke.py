"""Run the orders example over HTTP/3 from a clean wheel installation."""

import asyncio
from importlib.metadata import distribution
import os
from pathlib import Path
import platform
import runpy
import sys

from vector2 import _native
from vector2.rag import schema_sql


async def check(source, certificate, key):
    prefix = Path(sys.prefix).resolve()
    assert sys.base_prefix != sys.prefix
    assert Path(_native.__file__).resolve().is_relative_to(prefix)
    assert distribution("vector2api").version
    assert "CREATE POLICY tenant_chunks" in schema_sql()
    app = runpy.run_path(source)["app"]
    async with app.serve(cert=certificate, key=key, persist_pulse=False) as server:
        process = await asyncio.create_subprocess_exec(
            "curl", "--http3-only", "--fail", "--silent", "--show-error", "--max-time", "10",
            "--cacert", certificate, "--resolve", f"localhost:{server.port}:127.0.0.1",
            "-H", "Authorization: Bearer demo", "--write-out", "\n%{http_version} %{http_code}",
            f"https://localhost:{server.port}/orders?limit=2", stdout=asyncio.subprocess.PIPE,
        )
        body, _ = await process.communicate()
        assert process.returncode == 0 and body == b"[]\n3 200"
    print(f"CPython {platform.python_version()}, {os.confstr('CS_GNU_LIBC_VERSION')}")
    print("Installed orders example: HTTP/3 200 and expected JSON")


if __name__ == "__main__":
    asyncio.run(check(*sys.argv[1:]))
