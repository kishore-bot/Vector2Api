"""Evaluation runner for AI tools and agents over recorded cases.

A case file is JSON: {"cases": [{"id", "prompt", "expect_tools", "forbid_tools", "expect_text",
"recorded": {"text", "tools"}}]}. A case passes when every expected tool was called, no forbidden
tool was called, and the expected text (case-insensitive) appears in the answer.

Targets are async callables `Case -> Output`. `replay_target` is the fake provider: it returns the
recorded output, so CI never calls a model. A real provider is a target you write in application
code, with its own key from the vault. Scores are compared with a stored baseline, so a drop
beyond the tolerance is a regression and the run fails.
"""

import asyncio
import json
import math
from collections.abc import Awaitable, Callable, Mapping
from dataclasses import dataclass, field
from pathlib import Path

from vector2.core.errors import Invalid


MAX_CASES = 500
MAX_FILE_BYTES = 1024 * 1024
CASE_TIMEOUT = 30.0


@dataclass(frozen=True, slots=True)
class Output:
    """What a target produced for one case: the answer text and the names of tools it called."""

    text: str
    tools: tuple[str, ...] = ()


@dataclass(frozen=True, slots=True)
class Case:
    """One recorded question with its expectations."""

    id: str
    prompt: str
    expect_tools: tuple[str, ...] = ()
    forbid_tools: tuple[str, ...] = ()
    expect_text: str = ""
    recorded: Output | None = None


@dataclass(frozen=True, slots=True)
class Verdict:
    """The outcome of one case and the reasons it failed, if it did."""

    id: str
    passed: bool
    reasons: tuple[str, ...] = ()


@dataclass(frozen=True, slots=True)
class Report:
    """Totals, the score, the threshold check and the baseline comparison."""

    total: int
    passed: int
    score: float
    threshold: float
    threshold_ok: bool
    regression: bool
    verdicts: tuple[Verdict, ...] = field(default_factory=tuple)

    @property
    def ok(self) -> bool:
        return self.threshold_ok and not self.regression


Target = Callable[[Case], Awaitable[Output]]


def _strings(value, name: str) -> tuple[str, ...]:
    if value is None:
        return ()
    if type(value) is not list or len(value) > 16 or not all(type(v) is str and v for v in value):
        raise Invalid(f"{name} must be a list of up to 16 nonempty tool names.")
    return tuple(value)


def parse_cases(data: Mapping) -> tuple[Case, ...]:
    """Check a decoded case file and return its cases."""
    if type(data) is not dict or type(data.get("cases")) is not list:
        raise Invalid("A case file needs a top-level cases list.")
    if not 1 <= len(data["cases"]) <= MAX_CASES:
        raise Invalid("Keep a case file between 1 and 500 cases.")
    seen, cases = set(), []
    for item in data["cases"]:
        if type(item) is not dict or type(item.get("id")) is not str or type(item.get("prompt")) is not str:
            raise Invalid("Each case needs a string id and prompt.")
        case_id = item["id"]
        if not case_id or len(case_id) > 128 or case_id in seen:
            raise Invalid("Case IDs must be unique and 1 to 128 characters.")
        seen.add(case_id)
        recorded = item.get("recorded")
        output = None
        if recorded is not None:
            if type(recorded) is not dict or type(recorded.get("text")) is not str:
                raise Invalid("A recorded output needs text.")
            output = Output(recorded["text"], _strings(recorded.get("tools"), "recorded tools"))
        expect_text = item.get("expect_text", "")
        if type(expect_text) is not str:
            raise Invalid("expect_text must be text.")
        cases.append(Case(case_id, item["prompt"], _strings(item.get("expect_tools"), "expect_tools"),
                          _strings(item.get("forbid_tools"), "forbid_tools"), expect_text, output))
    return tuple(cases)


def load_cases(path: Path) -> tuple[Case, ...]:
    """Read a case file of at most one mebibyte."""
    path = Path(path)
    if path.stat().st_size > MAX_FILE_BYTES:
        raise Invalid("Keep the case file under 1 MiB.")
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        raise Invalid(f"The case file could not be read: {error}") from None
    return parse_cases(data)


def score(case: Case, output: Output) -> Verdict:
    """Compare one output with the case's expectations."""
    reasons = []
    called = set(output.tools)
    for tool in case.expect_tools:
        if tool not in called:
            reasons.append(f"expected tool not called: {tool}")
    for tool in case.forbid_tools:
        if tool in called:
            reasons.append(f"forbidden tool called: {tool}")
    if case.expect_text and case.expect_text.lower() not in output.text.lower():
        reasons.append("expected text missing")
    return Verdict(case.id, not reasons, tuple(reasons))


async def replay_target(case: Case) -> Output:
    """The fake provider: returns the recorded output. Cases without one fail as missing."""
    if case.recorded is None:
        raise Invalid(f"Case {case.id} has no recorded output.")
    return case.recorded


async def run(cases: tuple[Case, ...], target: Target = replay_target, *, threshold: float = 0.9,
              baseline: float | None = None, tolerance: float = 0.0) -> Report:
    """Run every case through the target. A target error fails that case and the run continues."""
    if not cases:
        raise Invalid("Run at least one case.")
    if not (isinstance(threshold, (int, float)) and math.isfinite(threshold) and 0 <= threshold <= 1):
        raise Invalid("Set the threshold from 0 to 1.")
    if not (isinstance(tolerance, (int, float)) and 0 <= tolerance <= 1):
        raise Invalid("Set the regression tolerance from 0 to 1.")
    verdicts = []
    for case in cases:
        try:
            output = await asyncio.wait_for(target(case), CASE_TIMEOUT)
            if type(output) is not Output:
                raise TypeError("target must return Output")
            verdicts.append(score(case, output))
        except (Exception, asyncio.TimeoutError) as error:  # one bad case must not hide the others
            verdicts.append(Verdict(case.id, False, (f"target failed: {type(error).__name__}",)))
    passed = sum(v.passed for v in verdicts)
    value = passed / len(cases)
    return Report(
        total=len(cases),
        passed=passed,
        score=value,
        threshold=float(threshold),
        threshold_ok=value >= threshold,
        regression=baseline is not None and value < baseline - tolerance,
        verdicts=tuple(verdicts),
    )


def report_json(report: Report) -> str:
    """A stable JSON report for CI and for saving as the next baseline."""
    return json.dumps({
        "total": report.total, "passed": report.passed, "score": round(report.score, 6),
        "threshold": report.threshold, "threshold_ok": report.threshold_ok, "regression": report.regression,
        "ok": report.ok,
        "failed": [{"id": v.id, "reasons": list(v.reasons)} for v in report.verdicts if not v.passed],
    }, indent=2, sort_keys=True)
