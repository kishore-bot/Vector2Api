"""The expiry words and the file reference of storage."""

import pytest

from vector2.errors import Invalid
from vector2.storage.files import MAX_LINK_SECONDS, FileRef, seconds_of


def test_expiry_words_become_seconds():
    assert seconds_of("30s") == 30
    assert seconds_of("10m") == 600
    assert seconds_of("2h") == 7200
    assert seconds_of("1d") == 86400
    assert seconds_of(120) == 120
    assert seconds_of("120") == 120


@pytest.mark.parametrize("bad", ["", "0", "0m", "10x", "m", True, -1, MAX_LINK_SECONDS + 1, "9" * 30])
def test_bad_expiry_is_refused(bad):
    with pytest.raises(Invalid):
        seconds_of(bad)


def test_file_ref_is_a_frozen_value():
    ref = FileRef("farms/cow.jpg")
    assert ref == FileRef("farms/cow.jpg")
    with pytest.raises(AttributeError):
        ref.path = "x"


def test_digits_that_int_cannot_read_are_refused_not_a_crash():
    for bad in ("\u00b2s", "\u00b2", "9" * 5000 + "s", "9" * 5000):
        with pytest.raises(Invalid):
            seconds_of(bad)
