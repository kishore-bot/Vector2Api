"""Roles (RBAC) and rules (ABAC), written as classes.

    class OrderCan(Can):
        READ = "orders:read"
        REFUND = "orders:refund"

    class Staff(Role):
        can = OrderCan.READ

    class Admin(Staff):              # everything of Staff, and more
        can = OrderCan.REFUND

    @rule(OrderCan.REFUND)
    class RefundRule:
        clock: Clock                 # injected

        def allow(self, user: Caller, order: Order, body: Refund) -> bool:
            return body.amount <= order.total

    app = App(Orders, provide=[Access(roles=[Staff, Admin], rules=[RefundRule])])

A route says what it needs: `@command(path="/{id}/refund", allow=OrderCan.REFUND)`.
The engine checks the role before any Python runs. Then the row is loaded in the
caller's tenant (locked in a command), and the rules decide. The handler loads
the row itself if it needs it. Everything fails closed: a rule that raises says
no, and a mistake in the declarations stops the app before it serves.

Roles that admins change while the app runs, per tenant:

    Access(roles=[Staff, Admin], stored=StoredRoles(refresh=5))

    @unit
    class Team:
        access: Access

        @command(path="/members/{user}/{role}", allow=AccessCan.MANAGE)
        async def give(self, user: str, role: str) -> None:
            await self.access.give(user, role)

The permissions and the roles of the code stay in the code. See `_stored.py` for
the rules of the calls. A permission that cannot wait for the next refresh is
`Can("orders:refund", fresh=True)`: it is asked in the database for each request,
which costs three queries, and two more for each stored role of the caller.

`only(self, row: Model, user: Caller)` says which rows a permission sees. It is
read once and put into the plans; until the engine gives every call its rule
sets, an app that has one is refused at the start.
"""

import inspect
import re
from collections.abc import Iterable
from typing import ClassVar

from vector2 import provider
from vector2.errors import StartupError

from ._stored import Calls, RoleInfo, StoredRoles

__all__ = ["SIGNED_IN", "Access", "AccessCan", "Can", "Role", "RoleInfo", "StoredRoles", "rule"]

_ROLE_NAME = re.compile(r"[a-z][a-z0-9-]{0,63}")


class Can(str):
    """The permissions of one part of the app:

        class OrderCan(Can):
            READ = "orders:read"
            REFUND = "orders:refund"
    """

    __vector_can__ = True
    signed_in: bool = False
    #: Asked in the database for each request. Needs stored roles.
    fresh: bool = False
    # Every permission of the class, in order.
    _all: ClassVar[tuple["Can", ...]] = ()
    # The rule classes that were declared for this permission.
    _rules: list[type]

    def __new__(cls, name: str, *, fresh: bool = False):
        made = super().__new__(cls, name)
        made.fresh = fresh is True
        made._rules = []
        return made

    def __init_subclass__(cls) -> None:
        super().__init_subclass__()
        found: dict[str, Can] = {}
        for name, value in list(vars(cls).items()):
            if name.startswith("_") or not isinstance(value, str):
                continue
            if value in found:
                raise StartupError(f"{cls.__name__}.{name}: the permission {str(value)!r} is there twice")
            found[value] = made = Can.__new__(cls, str(value), fresh=getattr(value, "fresh", False))
            setattr(cls, name, made)
        if not found:
            raise StartupError(f'{cls.__name__} has no permission. Add one, such as READ = "orders:read"')
        cls._all = tuple(found.values())


SIGNED_IN = Can("signed-in")
"""`allow=SIGNED_IN`: every caller with a valid token, whatever the roles."""
SIGNED_IN.signed_in = True


def _kebab(name: str) -> str:
    """`ShopAdmin` and `shop_admin` become `shop-admin`."""
    words = re.sub(r"(?<=[a-z0-9])(?=[A-Z])|(?<=[A-Z])(?=[A-Z][a-z])", "-", name)
    return words.replace("_", "-").strip("-").lower()


class Role:
    """A set of permissions with a name. A subclass has everything of its bases:

        class Admin(Staff):
            can = OrderCan.REFUND, OrderCan.DELETE

    The name in tokens is the class name in kebab case (`ShopAdmin` is
    `shop-admin`), or `class Admin(Role, name="boss")`."""

    __vector_role_class__ = True
    can: ClassVar[str | tuple[str, ...]] = ()
    name: ClassVar[str] = ""
    permissions: ClassVar[tuple[Can, ...]] = ()

    def __init_subclass__(cls, *, name: str | None = None) -> None:
        super().__init_subclass__()
        cls.name = _kebab(cls.__name__) if name is None else name
        if not _ROLE_NAME.fullmatch(cls.name):
            raise StartupError(f"{cls.__name__}: a role name has 1 to 64 letters a-z, digits and -, not {cls.name!r}")
        found: dict[Can, None] = {}
        for base in reversed(cls.__mro__):
            own = vars(base).get("can", ())
            for permission in (own,) if isinstance(own, str) else own:
                if not isinstance(permission, Can) or permission.signed_in:
                    raise StartupError(f"{base.__name__}.can has {permission!r}. Use the names of a Can class, "
                                       "such as OrderCan.READ")
                found[permission] = None
        cls.permissions = tuple(found)


def rule(*permissions: Can):
    """Marks a class that decides with more than the role: who owns the row, the
    amount, the time. It is asked on every route with this permission, after the
    role. `allow(self, user: Caller, order: Order, body: Refund) -> bool` says
    yes or no: only `True` is a yes. It gets, by type, the caller, a row (named
    by `{order_id}` or `{order}` in the path, or by `{id}` as in `/orders/{id}`)
    and the body. It may be
    `async`, and its annotated attributes are injected."""
    if not permissions or not all(isinstance(p, Can) and not p.signed_in for p in permissions):
        raise StartupError("@rule needs the names of a Can class: @rule(OrderCan.REFUND)")

    def mark[T: type](cls: T) -> T:
        if not isinstance(cls, type):
            raise StartupError(f"@rule goes on a class, not on {cls!r}")
        only = hasattr(cls, "only")
        if not only and not inspect.isfunction(getattr(cls, "allow", None)):
            raise StartupError(f"@rule goes on a class with a method allow or only, not on {cls.__name__}")
        if only:
            from vector2.db.rules import read

            read(cls)  # A mistake in the rule is told first.
            # Part B takes this line out: the engine does not yet give every call its rule sets.
            raise StartupError(f"{cls.__name__}: `only` is not enforced on every way to the data yet. Use `allow`, or a condition in the query")
        cls.__vector_rule__ = tuple(str(p) for p in permissions)
        for permission in permissions:
            permission._rules.append(cls)
        return provider(cls)

    return mark


def _row_rules(classes: tuple[type, ...]) -> None:
    """The rule sets of `only` for the database and the engine: one for each permission."""
    found: dict[str, list[type]] = {}
    for cls in classes:
        if hasattr(cls, "only"):
            for permission in cls.__vector_rule__:
                found.setdefault(permission, []).append(cls)
    if found:
        from vector2.db import rules

        rules.use(found.items())


class AccessCan(Can):
    #: Reading and changing stored roles.
    MANAGE = "access:manage"


class Access(Calls):
    """Everything about who may do what, in one object, given to the app:
    `App(..., provide=[Access(roles=[Staff, Admin], rules=[RefundRule])])`.

    With roles or rules, every route of the app names a permission, or says
    `public=True` or `allow=SIGNED_IN`. The permissions of a caller may name
    roles, beside or instead of single permissions.

    With `stored=StoredRoles()` the object also has the calls that change roles."""

    __vector_access__ = True

    def __init__(self, *, roles: Iterable[type[Role]] = (), rules: Iterable[type] = (), stored: object = None):
        if stored is not None and not isinstance(stored, StoredRoles):
            raise StartupError("Access(stored=...) takes StoredRoles()")
        self.stored = stored
        self.roles = tuple(roles)
        self.rules = tuple(rules)
        for role in self.roles:
            if not isinstance(role, type) or not issubclass(role, Role) or role is Role:
                raise StartupError(f"Access(roles=...) has {role!r}, which is no class of Role")
        for cls in self.rules:
            if not isinstance(cls, type) or "__vector_rule__" not in vars(cls):
                raise StartupError(f"Access(rules=...) has {cls!r}. Add @rule(...) above the class")
        _row_rules(self.rules)
