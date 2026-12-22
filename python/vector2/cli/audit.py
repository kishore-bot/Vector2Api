"""Opt-in OSV checks for locked, publicly distributed dependencies."""

import http.client
import json
import re
import tomllib
from pathlib import Path

from vector2.core.errors import CliError

_LIMIT = 4 * 1024 * 1024


def _query(queries):
    client = http.client.HTTPSConnection("api.osv.dev", timeout=10)
    try:
        client.request("POST", "/v1/querybatch", json.dumps({"queries": queries}).encode(),
                       {"Content-Type": "application/json"})
        reply = client.getresponse()
        if reply.status != 200:
            raise ValueError
        body = reply.read(_LIMIT + 1)
        if len(body) > _LIMIT:
            raise ValueError
        results = json.loads(body)["results"]
        if not isinstance(results, list) or len(results) != len(queries):
            raise ValueError
        return results
    finally:
        client.close()


def _packages(folder):
    for filename, ecosystem in (("uv.lock", "PyPI"), ("Cargo.lock", "crates.io")):
        path = folder / filename
        if not path.is_file():
            continue
        with path.open("rb") as stream:
            packages = tomllib.load(stream)["package"]
        for item in packages:
            source = item.get("source")
            if ecosystem == "PyPI":
                if source != {"registry": "https://pypi.org/simple"}:
                    continue
            elif source != "registry+https://github.com/rust-lang/crates.io-index":
                continue
            name, version = item["name"], item["version"]
            if not all(re.fullmatch(r"[A-Za-z0-9_.+!-]{1,256}", value) for value in (name, version)):
                raise ValueError
            yield ecosystem, name, version


def audit(folder: Path) -> int:
    """Send only public registry package names, ecosystems and versions to OSV."""
    try:
        packages = sorted(set(_packages(folder)))
        if not packages:
            raise CliError("No public dependencies found. Run vector audit beside uv.lock or Cargo.lock")
        if len(packages) > 10000:
            raise CliError("Too many dependencies for one audit. Check each project separately")
        found = set()
        for start in range(0, len(packages), 100):
            pending = [{"package": {"ecosystem": eco, "name": name}, "version": version}
                       for eco, name, version in packages[start:start + 100]]
            for _ in range(20):
                more = []
                for query, result in zip(pending, _query(pending), strict=True):
                    if not isinstance(result, dict) or "error" in result:
                        raise ValueError
                    for issue in result.get("vulns", []):
                        identifier = issue["id"]
                        if not re.fullmatch(r"[A-Za-z0-9_.:-]{1,128}", identifier):
                            raise ValueError
                        found.add((query["package"]["name"], query["version"], identifier))
                    if token := result.get("next_page_token"):
                        if not isinstance(token, str) or len(token) > 4096:
                            raise ValueError
                        more.append({**query, "page_token": token})
                if not more:
                    break
                pending = more
            else:
                raise ValueError
    except (OSError, http.client.HTTPException, KeyError, TypeError, ValueError, RecursionError):
        raise CliError("Audit incomplete. Check the lockfiles and OSV connectivity, then retry") from None
    for name, version, identifier in sorted(found):
        print(f"{name} {version}  {identifier}  Review https://osv.dev/vulnerability/{identifier}")
    print(f"Checked {len(packages)} public dependencies. {len(found)} advisories")
    return int(bool(found))
