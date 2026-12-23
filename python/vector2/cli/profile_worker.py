"""Private worker for a bounded local profile."""

import asyncio
import dataclasses
import json
import os
import sys
from pathlib import Path

from vector2 import _native
from vector2.cli.load import load_app
from vector2.config.settings import FLAVOR_VARIABLE
from vector2.core import osfs
from vector2.runtime.profile_metrics import Metrics


def load(target):
    os.environ[FLAVOR_VARIABLE] = "dev"
    app = load_app(target)
    if app._config.flavor != "dev":
        raise ValueError
    return app


async def run(pipe, mode, app, port, seconds, certificate):
    app._config.pulse = dataclasses.replace(app._config.pulse, enabled=True, persist=False,
                                            capacity=512, sample_every=1)
    metrics = Metrics(mode)
    async with app.serve("127.0.0.1", port, cert=certificate / "cert.pem", key=certificate / "key.pem") as server:
        if mode == "cpu":
            _native.start_profile(float(seconds))
        try:
            metrics.start(server)
            print(json.dumps({"port": server.port}), file=pipe, flush=True)
            loop = asyncio.get_running_loop()
            end = loop.time() + seconds
            # Do not accumulate catch-up callbacks when a handler stalls.
            while loop.time() < end:
                due = min(end, loop.time() + 0.05)
                await asyncio.sleep(max(0, due - loop.time()))
                metrics.sample(server, max(0, loop.time() - due))
            report = metrics.finish(server)
        finally:
            if mode == "cpu":
                stacks = _native.stop_profile()
        if mode == "cpu":
            report["native_stacks"] = stacks
    print(json.dumps(report, allow_nan=False, separators=(",", ":")), file=pipe, flush=True)


def main():
    descriptor, parent, mode, target, port, seconds, certificate = sys.argv[1:]
    _native.end_with_parent()
    if os.getppid() != int(parent):
        return
    with os.fdopen(int(descriptor), "w", encoding="utf-8") as pipe:
        app = load(target)
        asyncio.run(run(pipe, mode, app, int(port), int(seconds), Path(certificate)),
                    loop_factory=osfs.selector_loop_factory(app._config.server.loop))


if __name__ == "__main__":
    main()
