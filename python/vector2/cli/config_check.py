"""`vector config check`: the rules of each flavor, without starting the app."""

import json

from vector2.config.rules import run_checks, summary
from vector2.config.settings import FLAVORS, Config


def run_check(config: Config, flavor: str | None, as_json: bool) -> int:
    """Prints every finding. Returns 1 when a refused rule failed, else 0."""
    flavors = [flavor] if flavor else list(FLAVORS)
    found = run_checks(config, flavors)
    failed = any(finding.level == "error" for finding in found)
    if as_json:
        report = {
            "ok": not failed,
            "flavors": flavors,
            "summary": summary(found),
            "findings": [finding.as_dict() for finding in found],
        }
        print(json.dumps(report, indent=2, ensure_ascii=False))
    else:
        for finding in found:
            print(finding)
        print(f"{'failed' if failed else 'ok'}: {summary(found)}")
    return 1 if failed else 0
