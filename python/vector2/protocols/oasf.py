"""OASF: export this agent as an agent record for a directory.

Spec: AGNTCY Open Agentic Schema Framework (OASF). Target schema version: OASF_SCHEMA below.
UNVERIFIED: the version string and the field names (name, version, description, authors,
skills, locators) are written from memory of the schema. Check them against the current
OASF schema before publishing a record anywhere.

The skills are the operations this caller may use through `a2a` (the shared `Policy` decides
that). A caller with fewer permissions gets a smaller record. The locator must be HTTPS.
"""

from urllib.parse import urlsplit

from vector2.core.unit import Caller
from vector2.protocols.policy import Policy

OASF_SCHEMA = "0.3.0"


def record(policy: Policy, caller: Caller, *, name: str, version: str, description: str, url: str,
           authors: tuple[str, ...] = ()) -> dict:
    """Return an OASF-style record. Raises ValueError for bad input."""
    _text(name, "name", 128)
    _text(version, "version", 32)
    _text(description, "description", 1000)
    for author in authors:
        _text(author, "author", 128)
    if len(authors) > 16:
        raise ValueError("List at most 16 authors")
    parts = urlsplit(url) if type(url) is str and len(url) <= 2048 else None
    if parts is None or parts.scheme != "https" or not parts.hostname or parts.username or parts.password:
        raise ValueError("The locator must be an HTTPS URL without credentials")
    skills = [{"name": op["name"]} for op in policy.visible(caller, "a2a")]
    return {
        "schema_version": OASF_SCHEMA,
        "name": name,
        "version": version,
        "description": description,
        "authors": list(authors),
        "skills": skills,
        "locators": [{"type": "http", "url": url}],
    }


def _text(value, label: str, limit: int) -> None:
    if type(value) is not str or not value.strip() or len(value) > limit:
        raise ValueError(f"Give {label} as text of 1 to {limit} characters")
