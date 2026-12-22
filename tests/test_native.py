"""Python gets correct results from the C23, C++26 and Rust code paths."""

import random

import pytest

from vector2 import _native as vector2


def test_abi_version_is_1_0():
    assert vector2.abi_version() == (1, 0)


def test_checked_bytes_c23():
    assert vector2.checked_bytes(3, 4) == 12
    assert vector2.checked_bytes(0, 2**64 - 1) == 0
    assert vector2.checked_bytes(2**64 - 1, 1) == 2**64 - 1


@pytest.mark.parametrize("count,size", [(2**64 - 1, 2), (2**32, 2**32)])
def test_checked_bytes_overflow_raises(count, size):
    with pytest.raises(OverflowError):
        vector2.checked_bytes(count, size)


@pytest.mark.parametrize(
    "data,expected",
    [
        (b"", 0),
        (b"plain ascii", 11),
        (b'quote " here', 6),
        (b"back\\slash", 4),
        (b"tab\there", 3),
        (b"\x1f", 0),
        (b"\x20", 1),
        (b"\x7f\x80\xff", 3),
        ("héllo".encode(), 6),
    ],
)
def test_json_scan_known_answers(data, expected):
    assert vector2.cpp_json_first_escape(data) == expected
    assert vector2.rust_json_first_escape(data) == expected


def test_json_scan_c_and_rust_agree_on_random_and_edge_inputs():
    rng = random.Random(20261220)
    cases = [bytes([b]) for b in range(256)]
    cases += [bytes([b] * n) for b in (0x41, 0x1F) for n in (0, 1, 63, 64, 65)]
    for _ in range(5000):
        n = rng.randrange(0, 300)
        cases.append(bytes(rng.randrange(256) for _ in range(n)))
    for data in cases:
        cpp = vector2.cpp_json_first_escape(data)
        assert cpp == vector2.rust_json_first_escape(data), data
        assert 0 <= cpp <= len(data)
