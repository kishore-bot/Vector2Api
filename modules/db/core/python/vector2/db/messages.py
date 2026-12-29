"""The texts of the startup errors of plans. Each one names the place, the reason,
what to write instead, and the rule (traps.md). A branch or a loop on a request
value is not a plan: the route stays `async def` and calls the `@db` function with `await`."""


def rejected(where: str, construct: str, reason: str, instead: str, rule: str) -> str:
    return (
        f'vector2: {where}: "{construct}" is not allowed in an @db function.\n'
        f"  {reason}\n"
        f"  Write instead: {instead}\n"
        f"  Rule: {rule}"
    )


def traced(where: str, reason: str, instead: str, rule: str) -> str:
    return f"vector2: {where}: {reason}\n  Write instead: {instead}\n  Rule: {rule}"


BRANCH_HINT = (
    "A branch, a loop, or a retry that depends on a request value cannot be a plan. Keep the route "
    "`async def`, and call the @db functions in it with `await self.name(...)`; they join its transaction."
)
