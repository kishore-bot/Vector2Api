"""Serve the P52 proof app over HTTP/3 until killed."""
import asyncio
import pathlib
import sys

from app import app

WORK = pathlib.Path(__file__).resolve().parent
PORT = int(sys.argv[2]) if len(sys.argv) > 2 else 4433


async def main() -> None:
    async with app.serve("127.0.0.1", PORT, cert=WORK / "cert.pem", key=WORK / "key.pem"):
        print("READY", flush=True)
        await asyncio.Event().wait()


asyncio.run(main())
