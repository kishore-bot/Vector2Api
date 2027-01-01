"""What a start waits for besides the app: the modules, and under `vector2 dev` the
end of the version before."""

import asyncio

from vector2._engine import StartupError

# How long a module has to answer its `prepare` or `ready` service.
_MODULE_START = 30


async def started(app, kind):
    """Calls the services that modules name as `prepare` or `ready`, one after the
    other, in the order in which the modules were opened."""
    for module, service in app._module_starts(kind):
        try:
            async with asyncio.timeout(_MODULE_START):
                await app._module_start(module, service)
        except TimeoutError as error:
            raise StartupError(f"the module {module} did not answer {service} within {_MODULE_START}s") from error
        except Exception as error:
            raise StartupError(f"the module {module} cannot start: {error}") from error


class NotNeeded(Exception):
    """A newer version of `vector2 dev` takes the place of this one."""


async def turn_of(wait):
    """The port that `vector2 dev` gives, or None for that of the settings."""
    given = await asyncio.to_thread(wait)
    if given is None:
        raise NotNeeded
    return given[0]
