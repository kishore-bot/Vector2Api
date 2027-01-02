"""The answer of `client.call` in the types of the app."""

from uuid import UUID

from vector2.testing._typed import _build


def test_the_keys_of_a_dict_have_their_type():
    one = UUID(int=1)
    assert _build(dict[int, str], {"1": "a"}) == {1: "a"}
    assert _build(dict[UUID, int], {str(one): 2}) == {one: 2}
    assert _build(dict[str, list[int]], {"a": [1]}) == {"a": [1]}
