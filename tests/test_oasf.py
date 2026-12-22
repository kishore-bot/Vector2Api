"""P54 OASF export: the record lists only the skills this caller may use, with HTTPS locators."""

import pytest

from protocol_fixtures import ALICE, READER, build_policy
from vector2.protocols.oasf import OASF_SCHEMA, record

URL = "https://agent.example/a2a"


def test_record_lists_only_the_callers_skills():
    reader = record(build_policy(), READER, name="Items", version="0.1.0",
                    description="Item operations", url=URL)
    names = [skill["name"] for skill in reader["skills"]]
    assert "items.list" in names and "items.add" not in names and "admin.wipe" not in names
    alice = record(build_policy(), ALICE, name="Items", version="0.1.0", description="Item operations", url=URL)
    assert "items.add" in [skill["name"] for skill in alice["skills"]]
    assert reader["schema_version"] == OASF_SCHEMA
    assert reader["locators"] == [{"type": "http", "url": URL}]


def test_locator_must_be_https_without_credentials():
    for url in ("http://agent.example/a2a", "https://u:p@agent.example", "ftp://agent.example", "not a url"):
        with pytest.raises(ValueError):
            record(build_policy(), READER, name="Items", version="0.1.0", description="d", url=url)


def test_text_fields_are_bounded():
    with pytest.raises(ValueError):
        record(build_policy(), READER, name=" ", version="0.1.0", description="d", url=URL)
    with pytest.raises(ValueError):
        record(build_policy(), READER, name="x" * 129, version="0.1.0", description="d", url=URL)
    with pytest.raises(ValueError):
        record(build_policy(), READER, name="Items", version="0.1.0", description="d", url=URL,
               authors=tuple(f"a{i}" for i in range(17)))
