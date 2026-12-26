"""Asks the rules of one request. Python, because a rule and the loading of its row
are awaited. What may be asked is decided once at startup, in `_plan`."""

import inspect
import logging

from vector2.errors import Conflict, DeadlineExceeded, Forbidden, Unavailable, Uncertain

log = logging.getLogger("vector2.access")


async def check(spec, rules, caller, keys, body, writes):
    """Returns when every rule said `True`. Raises otherwise, and never says yes by
    mistake: a missing row is NotFound, a rule that fails is a no."""
    where, asks, rows = spec
    if caller is None:
        raise Forbidden("you may not do this")
    loaded = []
    for (owner, locked, unlocked), key in zip(rows, keys, strict=True):
        # A command (True) locks the row in its transaction.
        load = getattr(rules[owner], locked if writes is True else unlocked)
        loaded.append(await load(key))
    values = (caller, *loaded, body)
    for at, name, places in asks:
        try:
            answer = rules[at].allow(*[values[place] for place in places])
            if inspect.isawaitable(answer):
                answer = await answer
        except (Unavailable, DeadlineExceeded, Uncertain, Conflict):
            raise
        except Exception:
            log.exception("the rule %s of %s failed, so it says no", name, where)
            raise Forbidden("you may not do this") from None
        if answer is not True:
            log.info("refused by the rule %s: %s user=%r tenant=%r", name, where, caller.user_id, caller.tenant)
            raise Forbidden("you may not do this")
