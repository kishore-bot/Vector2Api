"""Puts `Access` into the routes when the app is built: checks the declarations,
and wraps a handler so that its row is loaded and its rules decide first."""

import dataclasses
import inspect
import logging
from collections.abc import Callable
from dataclasses import dataclass
from typing import TYPE_CHECKING, Any

from vector2.authz.roles import RULE_MARK, SIGNED_IN, Access, Can
from vector2.core.errors import DeadlineExceeded, Forbidden, StartupError, Unavailable
from vector2.core.types import hints, type_name
from vector2.core.unit import Caller, OperationMark
from vector2.data import batch
from vector2.data.db import Db
from vector2.data.model import Model
from vector2.data.select import Condition
from vector2.data.tx import Contended, current

if TYPE_CHECKING:
    from vector2.core.graph import Graph, Node
    from vector2.core.plan import Operation

log = logging.getLogger("vector2.access")


@dataclass(frozen=True, slots=True)
class _Rule:
    cls: type
    node: "Node"
    # The types that `allow` takes, in order. None: it has no `allow`.
    wants: tuple[type, ...] | None
    only: bool


class Policy:
    """The `Access` of an app with its rules, ready for the routes."""

    def __init__(self, graph: "Graph", access: Access):
        self.access = access
        # Without any of them, `Access` only sets the CORS rules and the default rate.
        self.strict = bool(access.roles or access.rules or access._stored)
        self.rules: dict[str, list[_Rule]] = {}
        for cls in access.rules:
            made = _read_rule(graph, cls)
            for permission in getattr(cls, RULE_MARK):
                self.rules.setdefault(str(permission), []).append(made)
        self.db: Node | None = graph.find(Db, "Access.stored", "app") if access._stored else None

    def learn(self, where: str, permission: str) -> None:
        """Takes in the permission of a route."""
        if permission in self.access._named:
            raise StartupError(f"{where}: allow names the role {permission}. Name a permission, such as OrderCan.READ")
        self.access._learn(permission)

    def finish(self) -> None:
        """After all routes: every rule that the code declares must be used."""
        for permission in self.access._known.values():
            for cls in permission._rules:
                if cls not in self.access.rules:
                    raise StartupError(f"{cls.__name__} is a rule for {str(permission)!r}, but it is not in "
                                       "Access(rules=...). Add it there")

    def fresh(self, permission: str | None) -> bool:
        return permission is not None and self.access._known[permission].fresh and self.db is not None


def policy_of(graph: "Graph") -> Policy | None:
    """The app's `Access`, from the provider that returns it."""
    found = graph._choose(Access, None, None, "the app needs Access")
    if not found:
        return None
    if len(found) > 1:
        raise StartupError(f"There is more than one Access: {', '.join(node.name for node in found)}. Keep one")
    (node,) = found
    if node.kind == "function":
        make = node.source
        if inspect.signature(make).parameters or inspect.iscoroutinefunction(make) or (
                inspect.isgeneratorfunction(make) or inspect.isasyncgenfunction(make)):
            raise StartupError(f"{node.name} returns Access, so it is a plain def without parameters: the app reads it "
                               "before it starts. StoredRoles() finds the database itself, and a rule class "
                               "gets its parts as annotated attributes")
        value = make()
    else:
        value = node.source() if node.kind == "class" else node.source
    if not isinstance(value, Access):
        raise StartupError(f"{node.name} must return an Access, not {type(value).__name__}")
    node.kind, node.source, node.takes, node.needs = "object", value, (), {}
    if node not in graph._nodes:
        graph._adopt(node)
    graph.values[node] = graph._shown[node] = value
    for user in graph.order:
        if node in user.needs.values():
            graph._fill(user)
    return Policy(graph, value)


def _read_rule(graph: "Graph", cls: type) -> _Rule:
    wants = None
    if (allow := getattr(cls, "allow", None)) is not None:
        found = hints(allow, f"{cls.__name__}.allow")
        wants = []
        for param in list(inspect.signature(allow).parameters.values())[1:]:
            here = f"{cls.__name__}.allow({param.name})"
            if param.kind is not param.POSITIONAL_OR_KEYWORD:
                raise StartupError(f"{here}: use plain parameters, without *, ** or /")
            hint = found.get(param.name)
            if not isinstance(hint, type):
                raise StartupError(f"{here} needs a type: Caller, a model such as Order, or the class of the body")
            if hint in wants:
                raise StartupError(f"{here}: there is one {hint.__name__} already")
            wants.append(hint)
    if (only := getattr(cls, "only", None)) is not None:
        given = list(inspect.signature(only).parameters.values())[1:]
        if len(given) != 1 or hints(only, f"{cls.__name__}.only").get(given[0].name) is not Caller:
            raise StartupError(f"{cls.__name__}.only takes one parameter: user: Caller")
    return _Rule(cls, graph.find(cls, "Access.rules", "app", home=cls.__module__),
                 None if wants is None else tuple(wants), only is not None)


def check(policy: Policy | None, operation: "Operation", asked: str | None, framework: bool) -> "Operation":
    """The last look at a compiled route."""
    if policy is None:
        if isinstance(asked, Can) and asked is not SIGNED_IN:
            raise StartupError(
                f"{operation.name} needs {str(asked)!r} of a Can class, but the app has no Access. Write a @provider that "
                "returns Access(roles=[...]) in the module of a unit, or pass it in App(provide=[...])"
            )
    elif policy.strict:
        if asked is not None and asked is not SIGNED_IN:
            policy.learn(operation.name, asked)
        if not operation.public and asked is None and not framework:
            raise StartupError(f"{operation.name} does not say who may call it. Set allow=..., such as OrderCan.READ, "
                               "allow=SIGNED_IN for everybody with a token, or public=True")
        if operation.raw or operation.native:
            _refuse_rules(policy, operation)
    return dataclasses.replace(operation, allow=None if asked is SIGNED_IN else asked and str(asked))


def _refuse_rules(policy: Policy, operation: "Operation") -> None:
    """These routes have no place where a rule could look at the row."""
    kind = "a raw route" if operation.raw else "a route that runs without Python"
    for made in policy.rules.get(operation.allow or "", ()):
        raise StartupError(f"{operation.name} is {kind}, so the rule {made.cls.__name__} cannot check it. "
                           "Write a @query or @command method, or use another permission")
    if policy.fresh(operation.allow):
        raise StartupError(f"{operation.name} is {kind}, so it cannot ask the database about {str(operation.allow)!r}, "
                           "which is fresh=True. Write a @query or @command method, or use another permission")


@dataclass(frozen=True, slots=True)
class Guard:
    """What happens in a route before its handler."""

    policy: Policy | None
    permission: str | None
    # Each `allow` rule, and the positions of its values.
    allows: tuple[tuple[_Rule, tuple[int, ...]], ...]
    onlys: tuple[_Rule, ...]
    # Position and model of each row to load: `order: Order` with `{id}` in the path.
    rows: tuple[tuple[int, type[Model]], ...]
    db: "Node | None"
    locks: bool
    fresh: bool

    @property
    def needs_caller(self) -> bool:
        return bool(self.fresh or self.allows or self.onlys)


def guard_of(graph: "Graph", policy: Policy | None, where: str, mark: OperationMark, rows: list[tuple[int, type[Model]]],
             body: tuple[int, type] | None, writes: bool) -> Guard | None:
    """The guard of one handler, or None when it needs none."""
    permission = None if mark.allow is None or mark.allow is SIGNED_IN else str(mark.allow)
    if policy is not None and permission is not None:
        policy.learn(where, mark.allow)
    found = policy.rules.get(permission or "", []) if policy is not None else []
    fresh = policy is not None and policy.fresh(permission)
    if fresh and mark.replica:
        raise StartupError(f"{where}: {permission!r} is fresh=True, and a replica can be behind. Leave replica=True out")
    if not rows and not found and not fresh:
        return None
    allows = []
    for made in found:
        if made.wants is None:
            continue
        places = []
        for wanted in made.wants:
            if wanted is Caller:
                places.append(-1)
                continue
            is_row = issubclass(wanted, Model)
            fits = [at for at, model in rows if model is wanted] if is_row else (
                [body[0]] if body is not None and body[1] is wanted else [])
            if not fits:
                raise StartupError(
                    f"{where} needs {permission!r}, whose rule {made.cls.__name__} decides with a {wanted.__name__}, "
                    + (f"but the route loads none. Take `row: {wanted.__name__}` with {{id}} in the path. For a list, "
                       "give the rule a method `only`" if is_row else
                       "but the body of the route is another class. Use one permission for each kind of change"))
            if len(fits) > 1:
                raise StartupError(f"{where} loads more than one {wanted.__name__}, so the rule {made.cls.__name__} "
                                   "cannot tell which one it decides about")
            places += fits
        allows.append((made, tuple(places)))
    onlys = tuple(made for made in found if made.only)
    return Guard(policy, permission, tuple(allows), onlys, tuple(rows),
                 graph.find(Db, where, "app") if rows else None, writes, fresh)


async def _ask(made: _Rule, method: Callable, args: tuple, where: str, caller: Caller) -> Any:
    """What a rule says. One that fails says no, unless the database is the reason."""
    try:
        answer = method(*args)
        return await answer if inspect.isawaitable(answer) else answer
    except (Unavailable, Contended, DeadlineExceeded):
        raise
    except Exception:
        log.exception("the rule %s of %s failed, so it says no", made.cls.__name__, where)
        raise _refusal(made, where, caller) from None


def _refusal(made: _Rule, where: str, caller: Caller) -> Forbidden:
    log.info("refused by the rule %s: %s user=%r tenant=%r", made.cls.__name__, where, caller.user_id, caller.tenant)
    return Forbidden("you may not do this")


def guarded(graph: "Graph", guard: Guard, where: str, call: Callable, is_async: bool, caller_at: int | None,
            extra: bool) -> Callable:
    """Wraps a bound handler. With `extra` the caller is there for the guard alone."""
    values = graph._shown

    async def run(*given):
        args = list(given)
        caller = None if caller_at is None else args[caller_at]
        if guard.fresh and guard.permission not in await guard.policy.access._stored._now(caller):
            raise Forbidden("request the permission required for this operation")
        if guard.onlys:
            only: dict[type, Condition] = {}
            for made in guard.onlys:
                condition = await _ask(made, values[made.node].only, (caller,), where, caller)
                if condition is True:
                    continue
                models = {column.model for column in condition.columns()} if isinstance(condition, Condition) else ()
                if len(models) != 1:
                    if condition is not False:
                        log.error("the rule %s must return a condition on one model, True or False, not %s",
                                  made.cls.__name__, type_name(type(condition)))
                    raise _refusal(made, where, caller)
                (model,) = models
                only[model] = only[model] & condition if model in only else condition
            batch.request().only = only
        if guard.rows:
            db = values[guard.db]
            # Only PostgreSQL has the command's own transaction to hold the lock.
            lock = guard.locks and type(db) is Db and current() is not None
            for at, model in guard.rows:
                args[at] = await db.get(model, args[at], lock=lock)
        for made, places in guard.allows:
            found = tuple(caller if at < 0 else args[at] for at in places)
            if await _ask(made, values[made.node].allow, found, where, caller) is not True:
                raise _refusal(made, where, caller)
        if extra:
            del args[caller_at]
        result = call(*args)
        return await result if is_async else result

    return run
