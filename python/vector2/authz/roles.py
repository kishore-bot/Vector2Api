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

    @provider
    def access() -> Access:
        return Access(roles=[Staff, Admin], rules=[RefundRule])

A route says what it needs: `@command(path="/{id}/refund", allow=OrderCan.REFUND)`.
The engine checks the role before any Python runs. Then the row is loaded in the
caller's tenant, and the rules decide with the user, the row and the body.
Everything fails closed: a rule that raises says no, and a mistake in the
declarations stops the app before it serves.
"""

import inspect
import re
from collections.abc import Iterable
from contextlib import asynccontextmanager
from typing import TYPE_CHECKING, Any, ClassVar

from vector2 import _native
from vector2.core.errors import StartupError
from vector2.core.route_limits import Rate
from vector2.core.unit import Caller, _valid_permission, kebab, provider
from vector2.web.cors import CorsPolicy, policy

if TYPE_CHECKING:
    from vector2.authz.stored import RoleInfo, StoredRoles
    from vector2.data.db import Db

RULE_MARK = "__vector_rule__"
ROLE_NAME = re.compile(r"[a-z][a-z0-9-]{0,63}")
MOST_PERMISSIONS = 1024


class Can(str):
    """The permissions of one part of the app:

        class OrderCan(Can):
            READ = "orders:read"
            REFUND = Can("orders:refund", fresh=True)

    `fresh=True` asks the database about the caller's stored roles for each
    request. The others see a changed role after at most a few seconds."""

    fresh: bool = False
    # Every permission of the class, in order.
    _all: ClassVar[tuple["Can", ...]] = ()
    _rules: list[type]

    def __new__(cls, name: str, *, fresh: bool = False):
        if not _valid_permission(name):
            raise StartupError(f"{name!r} is not a permission name. Use up to 256 bytes without spaces")
        made = super().__new__(cls, name)
        made.fresh = fresh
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
            found[value] = made = Can.__new__(cls, value, fresh=getattr(value, "fresh", False))
            setattr(cls, name, made)
        if not found:
            raise StartupError(f'{cls.__name__} has no permission. Add one, such as READ = "orders:read"')
        cls._all = tuple(found.values())


class AccessCan(Can):
    """What the calls of `Access` need."""

    # Add and change stored roles, and give them to users.
    MANAGE = Can("access:manage", fresh=True)


SIGNED_IN = Can("signed-in")
"""`allow=SIGNED_IN`: every caller with a valid token, whatever the roles."""


class Role:
    """A set of permissions with a name. A subclass has everything of its bases:

        class Admin(Staff):
            can = OrderCan.REFUND, OrderCan.DELETE

    The name in tokens and in the database is the class name in kebab case
    (`ShopAdmin` is `shop-admin`), or `class Admin(Role, name="boss")`."""

    can: ClassVar[str | tuple[str, ...]] = ()
    name: ClassVar[str] = ""
    permissions: ClassVar[tuple[Can, ...]] = ()

    def __init_subclass__(cls, *, name: str | None = None) -> None:
        super().__init_subclass__()
        cls.name = kebab(cls.__name__) if name is None else name
        if not ROLE_NAME.fullmatch(cls.name):
            raise StartupError(f"{cls.__name__}: a role name has 1 to 64 letters a-z, digits and -, not {cls.name!r}")
        found: dict[Can, None] = {}
        for base in reversed(cls.__mro__):
            own = vars(base).get("can", ())
            for permission in (own,) if isinstance(own, str) else own:
                if not isinstance(permission, Can) or permission is SIGNED_IN:
                    raise StartupError(f"{base.__name__}.can has {permission!r}. Use the names of a Can class, "
                                       "such as OrderCan.READ")
                found[permission] = None
        cls.permissions = tuple(found)


def rule(*permissions: str):
    """Marks a class that decides with more than the role: who owns the row, the
    amount, the time. It is asked on every route with this permission.

    `allow(self, user: Caller, order: Order, body: Refund) -> bool` says yes or
    no. It gets, by type, the caller, a row that the route loads, and the body.
    `only(self, user: Caller) -> Condition` says which rows the user sees at
    all: `return Order.owner == user.user_id`. It counts for single rows and for
    lists. `return True` shows every row. Both may be async, and a class may
    have both. Its annotated attributes are injected."""
    if not permissions or not all(isinstance(p, Can) and p is not SIGNED_IN for p in permissions):
        raise StartupError("@rule needs the names of a Can class: @rule(OrderCan.REFUND)")

    def mark[T: type](cls: T) -> T:
        if not isinstance(cls, type) or not any(inspect.isfunction(getattr(cls, name, None))
                                                for name in ("allow", "only")):
            raise StartupError(f"@rule goes on a class with a method allow or only, not on {cls!r}")
        setattr(cls, RULE_MARK, permissions)
        for permission in permissions:
            permission._rules.append(cls)
        return provider(cls)

    return mark


class Cors:
    """The websites whose pages may call the app: `Cors("https://shop.example.com")`."""

    def __init__(self, *origins: str, methods: Iterable[str] = ("GET", "HEAD", "QUERY", "POST", "PUT", "PATCH", "DELETE"),
                 headers: Iterable[str] = ("content-type", "authorization"), expose: Iterable[str] = (),
                 credentials: bool = False, max_age: int = 600):
        if not origins:
            raise StartupError('Cors needs a website, such as Cors("https://shop.example.com")')
        self._policy: CorsPolicy = policy(origins=origins, methods=methods, headers=headers, expose=expose,
                                          credentials=credentials, max_age=max_age)


class Access:
    """Everything about who may do what, in one place. A provider without
    parameters returns it, because the app reads it before it starts:

        @provider
        def access() -> Access:
            return Access(roles=[Staff, Admin], rules=[RefundRule], stored=StoredRoles(),
                          cors=Cors("https://shop.example.com"), rate=Rate(100, per="minute"))

    With it, every route of the app names a permission, or says `public=True`
    or `allow=SIGNED_IN`. `rate` counts for each route that has no own `rate`.

    A token names its roles in the claim of `[auth] permissions_claim`, beside
    or instead of single permissions. With `stored`, admins add roles and give
    them to users while the app runs. See `StoredRoles`."""

    def __init__(self, *, roles: Iterable[type[Role]] = (), rules: Iterable[type] = (),
                 stored: "StoredRoles | None" = None, cors: Cors | None = None, rate: Rate | None = None):
        self.roles = tuple(roles)
        self.rules = tuple(rules)
        for role in self.roles:
            if not isinstance(role, type) or not issubclass(role, Role) or role is Role:
                raise StartupError(f"Access(roles=...) has {role!r}, which is no class of Role")
        for cls in self.rules:
            if not hasattr(cls, RULE_MARK):
                raise StartupError(f"Access(rules=...) has {cls!r}. Add @rule(...) above the class")
        for what, items in (("roles", [role.name for role in self.roles]), ("rules", self.rules)):
            if len(set(items)) != len(items):
                raise StartupError(f"Access({what}=...) has the same one twice")
        if stored is not None:
            from vector2.authz.stored import StoredRoles

            if not isinstance(stored, StoredRoles):
                raise StartupError("Access(stored=...) needs StoredRoles()")
        if cors is not None and not isinstance(cors, Cors):
            raise StartupError('Access(cors=...) needs Cors("https://shop.example.com")')
        if rate is not None and not isinstance(rate, Rate):
            raise StartupError('Access(rate=...) needs Rate(100, per="minute")')
        self._stored, self._cors, self._rate = stored, cors, rate
        self._named = {role.name: role for role in self.roles}
        # Every permission that the code knows. The routes add theirs. See `vector2.authz.guard`.
        self._known: dict[str, Can] = {}
        self._table: Any = None
        self._learn(AccessCan.MANAGE)
        for role in self.roles:
            for permission in role.permissions:
                self._learn(permission)
        for cls in self.rules:
            for permission in getattr(cls, RULE_MARK):
                self._learn(permission)
        if clash := self._named.keys() & self._known.keys():
            raise StartupError(f"{min(clash)!r} is the name of a role and of a permission. Rename one")

    @property
    def permissions(self) -> tuple[str, ...]:
        """Every permission that a stored role may have, sorted."""
        return tuple(sorted(str(name) for name in self._known))

    def _learn(self, permission: str) -> None:
        """A permission of a Can class brings the others of its class. A plain text is only a name."""
        for each in type(permission)._all or (permission,) if isinstance(permission, Can) else (permission,):
            known = self._known.get(each)
            if known is None or (type(known) is Can and isinstance(each, Can)):
                self._known[str(each)] = each if isinstance(each, Can) else Can(each)
            elif isinstance(each, Can) and known.fresh != each.fresh:
                raise StartupError(f"{str(each)!r} is fresh in one Can class and not in another")
        if len(self._known) > MOST_PERMISSIONS:
            raise StartupError(f"an app has at most {MOST_PERMISSIONS} permissions")

    @asynccontextmanager
    async def _running(self, db: "Db | None"):
        """The table that the engine asks before each request."""
        table = _native.Roles()
        named = [(role.name, [str(name) for name in role.permissions]) for role in self.roles]
        self._table = table
        try:
            if self._stored is None:
                table.replace(named, [], [], None)
                yield table
                return
            async with self._stored._running(self, db, table, named):
                yield table
        finally:
            self._table = None

    def _caller(self, caller: Caller) -> Caller | None:
        """A caller read from a token, with what the roles add. None when the roles cannot be read
        now. Where the app itself does not run, only the roles of the code count."""
        if caller._limited:  # the engine already added the roles and then cut to the key
            return caller
        claims = caller.permissions
        if self._table is not None:
            names = self._table.permissions(caller.tenant, caller.user_id, list(claims))
            if names is None:
                return None
        else:
            given = (str(name) for claim in claims if claim in self._named for name in self._named[claim].permissions)
            names = dict.fromkeys([*claims, *given])
        return Caller._with_roles(caller.tenant, caller.user_id, tuple(names), claims)

    def _store(self) -> Any:
        if self._stored is None:
            raise StartupError("These roles are fixed in the code. Add Access(stored=StoredRoles())")
        return self._stored

    # For admins. Each call needs AccessCan.MANAGE, and nobody can give more than they have.

    async def add_role(self, name: str, permissions: Iterable[str]) -> "RoleInfo":
        """A new role of the caller's tenant."""
        return await self._store()._add_role(name, permissions)

    async def change_role(self, name: str, permissions: Iterable[str]) -> "RoleInfo":
        """Gives a stored role exactly these permissions."""
        return await self._store()._change_role(name, permissions)

    async def remove_role(self, name: str) -> None:
        """Deletes a stored role and takes it from everybody."""
        await self._store()._remove_role(name)

    async def give(self, user_id: str, role: str | type[Role]) -> None:
        """Gives a user a role: a stored one by its name, or a class of the code."""
        await self._store()._give(user_id, role)

    async def take(self, user_id: str, role: str | type[Role]) -> None:
        """Takes a role from a user."""
        await self._store()._take(user_id, role)

    async def list_roles(self) -> "list[RoleInfo]":
        """The roles that a user of this tenant can have: those of the code, then the stored ones."""
        return await self._store()._list_roles()

    async def roles_of(self, user_id: str) -> list[str]:
        """The names of the roles that this user was given here. Roles in a token are not in it."""
        return await self._store()._roles_of(user_id)

    async def first_admin(self, tenant: str, user_id: str, role: type[Role]) -> None:
        """Gives a new tenant its first admin, from trusted code such as a sign-up
        or a start hook. `Conflict` when the tenant has an admin already."""
        await self._store()._first_admin(tenant, user_id, role)


__all__ = ["SIGNED_IN", "Access", "AccessCan", "Can", "Cors", "Role", "rule"]
