"""The app of the tests of jobs. A test may also start it in a second process:
`python shop.py CONFIG_FILE SECONDS MARKS_FILE`."""

import asyncio
import os
import pathlib
import sys

from vector2 import App, Caller, command, query, unit
from vector2.jobs import job, job_id

SEEN: list = []
# A file that each scheduled run writes a line to, shared by several processes.
MARKS: list[str] = []


@unit
class Shop:
    @job(retries=1, deadline="5s", aliases=("Shop.old_receipt",))
    async def receipt(self, order: str, copies: int = 1) -> None:
        SEEN.append((order, copies, job_id()))

    @job(retries=1)
    async def mine(self, caller: Caller, note: str) -> None:
        SEEN.append((caller.tenant, note, job_id()))

    @job(retries=0)
    async def broken(self, secret: str) -> None:
        raise ValueError(secret)

    @job(every="1s", overlap="allow")
    async def pulse(self) -> None:
        for path in MARKS:
            with open(path, "a", encoding="utf-8") as marks:
                marks.write(f"{os.getpid()} {job_id()}\n")

    @command(public=True)
    async def order(self, order: str) -> str:
        return await self.receipt.later(order)

    @command(public=True)
    async def twice(self, order: str) -> list[str]:
        receipt = self.receipt.options(key=order, after="1h")
        return [await receipt.later(order), await receipt.later(order)]

    @query(public=True)
    async def look(self) -> str:
        return await self.receipt.later("never")


def config(database: str, jobs: str = "") -> str:
    return (f'[server]\nhttp_tcp = true\n{database}\n[modules]\nuse = ["db", "sqlite", "jobs"]\n'
            f'[jobs]\npoll = "100ms"\n{jobs}')


async def hold(text: str, seconds: float) -> None:
    async with App(Shop, config=text).serve(port=0):
        await asyncio.sleep(seconds)


if __name__ == "__main__":
    MARKS.append(sys.argv[3])
    asyncio.run(hold(pathlib.Path(sys.argv[1]).read_text(encoding="utf-8"), float(sys.argv[2])))
