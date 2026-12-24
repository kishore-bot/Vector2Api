"""Decimals sort as Python's Decimal sorts them, on the key that SQLite and Neo4j store.

The random cases use a fixed seed, so a failure can be run again exactly.
"""

import random
import sqlite3
from decimal import Decimal

import pytest
from vector2.core.errors import Invalid
from vector2.data.port import codec

SEED = 20261224


def random_decimal(rng: random.Random) -> Decimal:
    """Any value the key holds: 1 to 34 digits, trailing zeros, zero, and exponents to the limit."""
    length = rng.randint(1, codec.SORT_DIGITS)
    digits = [rng.randint(0, 9) for _ in range(length)]
    if rng.random() < 0.8:
        digits[0] = rng.randint(1, 9)
    if rng.random() < 0.2:
        digits[-1] = 0  # a trailing zero
    if rng.random() < 0.05:
        digits = [0]
    adjusted = rng.choice(
        [rng.randint(-6, 6), rng.randint(-codec.SORT_EXPONENT, codec.SORT_EXPONENT)]
    )
    exponent = adjusted - len(digits) + 1
    sign = rng.randint(0, 1)
    return Decimal((sign, tuple(digits), exponent))


def random_values(count: int = 400) -> list[Decimal]:
    rng = random.Random(SEED)
    return [random_decimal(rng) for _ in range(count)]


def test_random_decimals_sort_as_python_sorts_them():
    values = random_values()
    by_key = sorted(values, key=codec.sort_key)
    assert by_key == sorted(values)


def test_equal_numbers_have_equal_keys_and_different_numbers_different_keys():
    values = random_values()
    for left in values[:150]:
        for right in values[150:300]:
            assert (left == right) == (codec.sort_key(left) == codec.sort_key(right)), (
                left,
                right,
            )


def test_keys_have_one_width_so_text_order_is_number_order():
    for value in random_values(200) + [Decimal(0), Decimal("-0"), Decimal("1E-999")]:
        assert len(codec.sort_key(value)) == 1 + 4 + codec.SORT_DIGITS


@pytest.mark.parametrize(
    "pair",
    [
        (Decimal(-10), Decimal("-9.5")),
        (Decimal("-12.5"), Decimal(-12)),
        (Decimal("-0.0001"), Decimal(0)),
        (Decimal(0), Decimal("0.00000001")),
        (Decimal(9), Decimal(10)),
        (Decimal(12), Decimal("12.5")),
        (Decimal("9.99E+998"), Decimal("1E+999")),
        (Decimal("-1E-999"), Decimal(0)),
    ],
)
def test_edge_pairs_are_in_number_order(pair):
    low, high = pair
    assert codec.sort_key(low) < codec.sort_key(high)


def test_trailing_zeros_and_exponent_form_have_one_key():
    assert codec.sort_key(Decimal("12.50")) == codec.sort_key(Decimal("12.5"))
    assert codec.sort_key(Decimal("1.25E+1")) == codec.sort_key(Decimal("12.5"))


def test_the_limits_are_refused_with_invalid_and_no_more():
    codec.sort_key(Decimal("1" * codec.SORT_DIGITS))
    with pytest.raises(Invalid, match="significant digits"):
        codec.sort_key(Decimal("1" * (codec.SORT_DIGITS + 1)))
    codec.sort_key(Decimal("1E+999"))
    with pytest.raises(Invalid, match="exponent"):
        codec.sort_key(Decimal("1E+1000"))
    with pytest.raises(Invalid, match="exponent"):
        codec.sort_key(Decimal("1E-1000"))
    with pytest.raises(Invalid, match="finite"):
        codec.sort_key(Decimal("NaN"))


def test_a_change_is_exact_and_never_a_float():
    assert codec.exact_move(Decimal("0.1"), 0.2, True) == Decimal("0.3")
    # 1E+999 plus 1E-999 needs about 2000 digits: a default context would round it to 1E+999.
    assert codec.exact_move(Decimal("1E+999"), Decimal("1E-999"), True) > Decimal(
        "1E+999"
    )
    assert codec.exact_move(Decimal(10), Decimal("0.01"), False) == Decimal("9.99")


def test_sqlite_orders_and_matches_decimals_by_the_registered_key():
    """The function the SQLite connection registers, used the way the SQL uses it."""
    connection = sqlite3.connect(":memory:")
    connection.create_function("vector2_sort", 1, codec.sort_text, deterministic=True)
    connection.execute("CREATE TABLE t (x TEXT)")
    # 0.2.0 wrote "12.50"; the new form is "12.5". Both must sort and match as the number.
    connection.executemany(
        "INSERT INTO t VALUES (?)",
        [("12.50",), ("-3",), ("0.001",), ("100",), ("12.5",)],
    )
    ordered = [
        row[0] for row in connection.execute("SELECT x FROM t ORDER BY vector2_sort(x)")
    ]
    assert ordered == ["-3", "0.001", "12.50", "12.5", "100"]
    matched = connection.execute(
        "SELECT count(*) FROM t WHERE vector2_sort(x) = ?",
        (codec.sort_key(Decimal("12.5")),),
    ).fetchone()[0]
    assert matched == 2
    connection.close()
