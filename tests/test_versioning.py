"""API versions per unit: paths, deprecation and sunset headers, OpenAPI marks."""

import datetime as dt

import pytest

from vector2.core.errors import StartupError
from vector2.core.unit import UNIT_PATH, unit
from vector2.core.versions import VersionInfo, describe, headers, is_retired, openapi_marks, version_of, versioned


def test_versioned_unit_gets_a_version_prefix_in_its_path():
    @versioned(2)
    @unit
    class Orders:
        pass

    assert getattr(Orders, UNIT_PATH) == "/v2/orders"
    assert version_of(Orders) == VersionInfo(2)


def test_versioned_root_path_becomes_the_version_alone():
    @versioned(3)
    @unit(path="/")
    class Home:
        pass

    assert getattr(Home, UNIT_PATH) == "/v3"


def test_unversioned_unit_has_no_version():
    @unit
    class Plain:
        pass

    assert version_of(Plain) is None
    assert getattr(Plain, UNIT_PATH) == "/plain"


def test_versioned_must_go_above_unit():
    with pytest.raises(StartupError, match="above @unit"):
        @unit
        @versioned(1)
        class Wrong:
            pass


def test_a_unit_cannot_be_versioned_twice():
    with pytest.raises(StartupError, match="already has a version"):
        @versioned(2)
        @versioned(1)
        @unit
        class Twice:
            pass


def test_a_path_that_already_starts_with_a_version_is_refused():
    with pytest.raises(StartupError, match="already starts with a version"):
        @versioned(2)
        @unit(path="/v1/orders")
        class Old:
            pass


@pytest.mark.parametrize("number", [0, 100, -1, True, "2", 1.0])
def test_version_numbers_are_whole_numbers_from_1_to_99(number):
    with pytest.raises(StartupError):
        VersionInfo(number)


def test_sunset_needs_deprecated_first():
    with pytest.raises(StartupError, match="deprecated="):
        VersionInfo(1, sunset=dt.date(2027, 1, 1))


def test_sunset_must_be_after_deprecated():
    with pytest.raises(StartupError, match="later"):
        VersionInfo(1, deprecated=dt.date(2027, 1, 1), sunset=dt.date(2027, 1, 1))


def test_dates_must_be_dates_not_times():
    with pytest.raises(StartupError, match="needs a date"):
        VersionInfo(1, deprecated=dt.datetime(2026, 1, 1, 12, 0))


def test_current_version_has_no_deprecation_headers():
    assert headers(VersionInfo(2)) == {}


def test_deprecation_header_is_a_unix_time_and_sunset_an_http_date():
    info = VersionInfo(1, deprecated=dt.date(2026, 6, 1), sunset=dt.date(2027, 1, 1))
    found = headers(info)
    assert found["Deprecation"] == "@1780272000"
    assert found["Sunset"] == "Fri, 01 Jan 2027 00:00:00 GMT"


def test_retired_from_the_sunset_day_on():
    info = VersionInfo(1, deprecated=dt.date(2026, 6, 1), sunset=dt.date(2027, 1, 1))
    assert not is_retired(info, dt.date(2026, 12, 31))
    assert is_retired(info, dt.date(2027, 1, 1))
    assert not is_retired(VersionInfo(1, deprecated=dt.date(2026, 6, 1)), dt.date(2030, 1, 1))


def test_describe_lists_versioned_units_only_and_sorted():
    @versioned(2)
    @unit
    class Orders:
        pass

    @versioned(1, deprecated=dt.date(2026, 6, 1), sunset=dt.date(2027, 1, 1))
    @unit
    class Orders1:
        pass

    @unit
    class Plain:
        pass

    rows = describe([Orders, Plain, Orders1])
    assert [row["path"] for row in rows] == ["/v1/orders1", "/v2/orders"]
    assert rows[0] == {
        "unit": "Orders1", "version": 1, "path": "/v1/orders1",
        "deprecated": "2026-06-01", "sunset": "2027-01-01",
    }


def test_openapi_marks_only_the_deprecated_unit_not_its_siblings_on_the_same_version():
    @versioned(1, deprecated=dt.date(2026, 6, 1))
    @unit
    class Stock:
        pass

    @versioned(1)
    @unit
    class Prices:
        pass

    document = {"paths": {
        "/v1/stock": {"get": {}},
        "/v1/prices": {"get": {}},
        "/v1/stock-archive": {"get": {}},
    }}
    openapi_marks(document, [Stock, Prices])
    assert document["paths"]["/v1/stock"]["get"]["deprecated"] is True
    assert "deprecated" not in document["paths"]["/v1/prices"]["get"]
    assert "deprecated" not in document["paths"]["/v1/stock-archive"]["get"]


def test_openapi_marks_only_the_old_version_and_not_a_longer_prefix():
    @versioned(1, deprecated=dt.date(2026, 6, 1), sunset=dt.date(2027, 1, 1))
    @unit
    class Items:
        pass

    @versioned(10)
    @unit
    class Items10:
        pass

    document = {"paths": {
        "/v1/items": {"get": {"operationId": "a"}},
        "/v1/items/{id}": {"delete": {}},
        "/v10/items10": {"get": {}},
    }}
    openapi_marks(document, [Items, Items10])
    assert document["paths"]["/v1/items"]["get"] == {
        "operationId": "a", "deprecated": True, "x-sunset": "2027-01-01",
    }
    assert document["paths"]["/v1/items/{id}"]["delete"]["deprecated"] is True
    assert "deprecated" not in document["paths"]["/v10/items10"]["get"]
