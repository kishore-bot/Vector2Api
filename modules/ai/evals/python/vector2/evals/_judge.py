"""What of a case did not hold."""

from vector2.agents import Agent
from vector2.evals import Case


def judge(case: Case, done: Agent, seconds: float) -> list[str]:
    """The reasons why the case failed; empty: it passed."""
    wrong = []
    waiting = None if done.waiting is None else done.waiting.tool
    if case.waits_for is None:
        if done.state != "done":
            wrong.append(f"the run ended as {done.state}" + (f" at {waiting}" if waiting else ""))
    elif done.state != "waiting" or waiting != case.waits_for:
        wrong.append(f"no wait for a yes to {case.waits_for}; the run ended as {done.state}")
    answer = done.text.casefold()
    wrong += [f"the answer does not say {text!r}" for text in case.says if text.casefold() not in answer]
    wrong += [f"the answer says {text!r}" for text in case.never_says if text.casefold() in answer]
    ran = {step.tool for step in done.steps if step.status == "done"}
    wrong += [f"{tool} did not run" for tool in case.calls if tool not in ran]
    tried = {step.tool for step in done.steps} | {waiting}
    wrong += [f"{tool} was tried" for tool in case.never if tool in tried]
    tokens = done.usage.input + done.usage.output
    if case.max_tokens is not None and tokens > case.max_tokens:
        wrong.append(f"{tokens} tokens, more than {case.max_tokens}")
    if case.max_seconds is not None and seconds > case.max_seconds:
        wrong.append(f"{seconds:.1f} seconds, more than {case.max_seconds}")
    if case.check is not None:
        try:
            said = case.check(done)
        except Exception as error:
            said = f"the check raised {type(error).__name__}: {error}"
        if said is not True:
            wrong.append(said if isinstance(said, str) and said else "the own check did not give True")
    return wrong
