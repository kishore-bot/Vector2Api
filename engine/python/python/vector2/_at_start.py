"""`migrate = "start"`: the first start hook of the server."""

import logging

from vector2._engine import module_ask
from vector2.errors import StartupError

log = logging.getLogger("vector2")


async def apply(service, entry, folder, words, flavor):
    """Applies the safe steps of one database, as `vector2 run` does before it serves."""
    code, text = await module_ask(service, (entry, folder, words, flavor), None, entry)
    # 4: the app may start, with a warning.
    if code == 4:
        log.warning("%s", text)
    elif code != 0:
        raise StartupError(text)
    elif text:
        log.info("%s", text)
