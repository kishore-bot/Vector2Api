"""Roles and rules: what stops the app, and what a request may do. Needs the
module `roles` installed and VECTOR2_TEST_ROLES set; otherwise it is skipped.
Rules that look at a row are in test_rows.py."""

import os
from dataclasses import dataclass

import pytest

if not os.environ.get("VECTOR2_TEST_ROLES"):
    pytest.skip("VECTOR2_TEST_ROLES is not set", allow_module_level=True)

from vector2 import App, Caller, command, provider, query, unit  # noqa: E402
from vector2.errors import StartupError  # noqa: E402
from vector2.roles import SIGNED_IN, Access, Can, Role, rule  # noqa: E402

CONFIG = '[server]\nhttp_tcp = true\n[modules]\nuse = ["roles"]\n'
TOKENS = {
    "viewer": Caller("acme", "vi", ("viewer",)),
    "staff": Caller("acme", "st", ("staff",)),
    "direct": Caller("acme", "di", ("orders:read",)),
    "none": Caller("acme", "no"),
}


class OrderCan(Can):
    READ = "orders:read"
    WRITE = "orders:write"
    REFUND = "orders:refund"


class Viewer(Role):
    can = OrderCan.READ


class Staff(Viewer):
    can = OrderCan.WRITE, OrderCan.REFUND


@dataclass
class Refund:
    amount: int


@rule(OrderCan.REFUND)
class RefundRule:
    def allow(self, user: Caller, body: Refund) -> bool:
        if body.amount < 0:
            raise ValueError("a rule that fails")
        if body.amount == 7:
            return 1  # truthy, and still not a yes
        return body.amount <= 100 and user.user_id == "st"


@unit
class Orders:
    @query(path="/", allow=OrderCan.READ)
    def all(self, user: Caller) -> list[str]:
        return list(user.permissions)

    @query(allow=SIGNED_IN)
    def mine(self) -> str:
        return "mine"

    @query(public=True)
    def open(self) -> str:
        return "open"

    @command(path="/refund", allow=OrderCan.REFUND)
    async def refund(self, body: Refund) -> int:
        return body.amount


def access(**more) -> Access:
    return Access(roles=[Viewer, Staff], rules=[RefundRule], **more)


def app(*units, given=None, tokens=TOKENS, config=CONFIG) -> App:
    return App(*units, provide=[given or access()], tokens=tokens, config=config)


def bearer(token: str) -> dict:
    return {"authorization": f"Bearer {token}"}


async def test_roles_in_the_token_give_permissions(serving):
    async with serving(app(Orders)) as (client, _):
        for token, status in (("viewer", 200), ("staff", 200), ("direct", 200), ("none", 403)):
            reply = await client.call("GET", "/orders", headers=bearer(token))
            assert reply.status == status, (token, reply.body)
        reply = await client.call("GET", "/orders", headers=bearer("staff"))
        assert set(reply.json) == {"staff", "orders:read", "orders:write", "orders:refund"}
        assert (await client.call("GET", "/orders/mine", headers=bearer("none"))).status == 200
        assert (await client.call("GET", "/orders/mine")).status == 401
        assert (await client.call("GET", "/orders/open")).status == 200


async def test_only_a_true_of_the_rule_is_a_yes(serving):
    async with serving(app(Orders)) as (client, _):
        for token, amount, status in (
            ("staff", 5, 200), ("staff", 101, 403), ("staff", 7, 403), ("staff", -1, 403), ("viewer", 5, 403),
        ):
            reply = await client.call("POST", "/orders/refund", {"amount": amount}, headers=bearer(token))
            assert reply.status == status, (token, amount, reply.body)


@unit
class Silent:
    @query(path="/")
    def all(self) -> str:
        return "no allow"


@unit
class Named:
    @query(path="/", allow="staff")
    def all(self) -> str:
        return "a role name"


@unit
class Public:
    @query(path="/", public=True)
    def all(self) -> str:
        return "public"


def test_a_route_without_allow_or_with_a_role_name_stops_the_app():
    for bad in (Silent, Named):
        with pytest.raises(StartupError):
            app(bad, Orders)


def test_a_rule_that_is_not_asked_or_not_listed_stops_the_app():
    with pytest.raises(StartupError, match="rules"):
        app(Orders, given=Access(roles=[Viewer, Staff]))
    # A rule class counts also when Access is empty.
    with pytest.raises(StartupError, match="rules"):
        app(Orders, given=Access())
    with pytest.raises(StartupError, match="never be asked"):
        app(Public, given=Access(rules=[RefundRule]))


def test_a_can_permission_needs_an_access():
    with pytest.raises(StartupError, match="Access"):
        App(Orders, tokens=TOKENS, config=CONFIG)


def test_an_access_that_the_app_does_not_get_is_refused():
    def made() -> Access:
        return access()

    with pytest.raises(StartupError):
        app(Orders, given=provider(made))
    with pytest.raises(StartupError, match="module roles"):
        app(Orders, config="[server]\nhttp_tcp = true\n")


def test_what_is_not_built_is_refused():
    with pytest.raises(StartupError, match="fresh"):
        Can("orders:x", fresh=True)
    with pytest.raises(StartupError, match="stored"):
        Access(stored=object())
    with pytest.raises(StartupError, match="only"):

        @rule(OrderCan.READ)
        class OwnOrders:
            def allow(self) -> bool:
                return True

            def only(self, user: Caller):
                return True


def test_wrong_declarations_are_refused():
    with pytest.raises(StartupError):

        class Twice(Can):
            A = "x:y"
            B = "x:y"

    with pytest.raises(StartupError):

        class Bad(Role):
            can = "orders:read"

    with pytest.raises(StartupError, match="twice"):
        app(Orders, given=Access(roles=[Viewer, Viewer]))
