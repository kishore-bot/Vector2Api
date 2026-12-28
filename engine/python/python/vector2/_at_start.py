"""`app.serve()` of an app with a database that says `migrate = "start"`: the
safe steps are applied first, as `vector2 run` does."""

import contextlib
import logging

from vector2 import _loop
from vector2.errors import StartupError

log = logging.getLogger("vector2")


class _Jobs:
    """The runs, as `_loop._command` asks for them one by one."""

    def __init__(self, runs, flavor):
        self.left = list(runs)
        self.dev = flavor == "dev"

    def next(self):
        return self.left.pop(0) if self.left else None

    def done(self, code, text):
        # 4: the app may start, with a warning.
        if code == 4:
            log.warning("%s", text)
        elif code != 0 and self.dev:
            # In dev the models may be ahead of the files of migrations/: serve, and say it.
            log.warning("%s", text)
        elif code != 0:
            raise StartupError(text)
        elif text:
            log.info("%s", text)


@contextlib.asynccontextmanager
async def serving(app, host, port, folder, flavor, runs):
    # A broken rule of the flavor stops the start before anything is changed.
    for warning in app._enforce():
        log.warning(warning)
    await _loop._command(app, _Jobs(runs, flavor), folder, flavor)
    async with _loop.serving(app, host, port) as server:
        yield server
