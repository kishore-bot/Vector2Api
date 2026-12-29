"""A UTCP service is used only by the named tenant with the permission, and never on an inner address."""

import os

import pytest

if not os.environ.get("VECTOR2_TEST_EXPERIMENTAL"):
    pytest.skip("the experimental protocol modules are not installed", allow_module_level=True)

from vector2 import App, Caller, query, unit  # noqa: E402
from vector2.utcp import Remote  # noqa: E402


@unit
class Tools:
    remote: Remote

    @query
    async def names(self) -> list[str]:
        return [tool.name for tool in await self.remote.tools()]


CONFIG = (
    '[server]\nhttp_tcp = true\n[modules]\nuse = ["utcp"]\n[utcp]\n'
    'origin = "https://127.0.0.1"\nmanual_path = "/utcp"\ntenant = "orders"\n'
    'permission = "catalog:read"\ntools = ["read=/tools/read"]\n'
)


async def test_only_the_named_caller_reaches_the_service_and_no_inner_address(serving):
    tokens = {
        "reader": Caller("orders", "ann", ("catalog:read",)),
        "other-tenant": Caller("billing", "ann", ("catalog:read",)),
        "ordinary": Caller("orders", "bob"),
    }
    async with serving(App(Tools, config=CONFIG, tokens=tokens)) as (client, _):
        assert (await client.call("GET", "/tools/names")).status == 401
        for token in ("other-tenant", "ordinary"):
            assert (await client.call("GET", "/tools/names", headers=client.bearer(token))).status == 403
        # Who may gets "unavailable". That the address itself is refused is a Rust test of the module.
        assert (await client.call("GET", "/tools/names", headers=client.bearer("reader"))).status == 503
