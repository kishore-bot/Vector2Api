"""A text with a zero byte is PostgreSQL's refusal, and the client's mistake: the
answer is 400 Invalid, not a 500. Needs PostgreSQL, through the `database` fixture."""

from dataclasses import dataclass

from vector2.config.settings import Config
from vector2.core.errors import Invalid
from vector2.data.db import open_db


@dataclass
class Echo:
    value: str


async def test_a_zero_byte_in_a_text_is_the_clients_bad_request(database):
    async with open_db(Config({"database": database}).database) as db:
        text = "a\x00b"
        try:
            await db.sql(t"SELECT {text}::text AS value", Echo)
        except Invalid as error:
            assert error.status == 400
            assert error.code == "E_VALIDATION"
            assert str(error) == "the request is not valid"  # as a Rust route says it
            assert "zero byte" in str(error.__cause__)
        else:
            raise AssertionError("a zero byte was stored")


async def test_other_text_is_stored_as_it_is(database):
    async with open_db(Config({"database": database}).database) as db:
        text = "a\u00e9b \u2603"
        [row] = await db.sql(t"SELECT {text}::text AS value", Echo)
        assert row.value == text
