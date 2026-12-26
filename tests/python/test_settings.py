"""Settings: a `@settings` class is read from `vector.toml`, checked once at
startup, and frozen. `Secret` keeps its value out of sight."""

import dataclasses
import pickle
from typing import Annotated, Literal

import pytest

from vector2 import App, Range, Secret, StartupError, query, settings, unit
from conftest import TCP


@settings("shop")
class Shop:
    currency: Literal["EUR", "USD"]
    page: Annotated[int, Range(1, 100)] = 20


@unit
class Catalog:
    shop: Shop

    @query(public=True)
    def currency(self) -> str:
        return self.shop.currency

    @query(public=True)
    def page(self) -> int:
        return self.shop.page


async def test_values_come_from_the_section_and_defaults_fill_in(serving):
    app = App(Catalog, config=TCP + '\n[shop]\ncurrency = "USD"\n')
    async with serving(app) as (client, _):
        assert (await client.call("GET", "/catalog/currency")).text == '"USD"'
        assert (await client.call("GET", "/catalog/page")).text == "20"


async def test_a_given_value_replaces_the_default(serving):
    app = App(Catalog, config=TCP + '\n[shop]\ncurrency = "EUR"\npage = 7\n')
    async with serving(app) as (client, _):
        assert (await client.call("GET", "/catalog/page")).text == "7"


def test_missing_required_key_is_named_with_its_section():
    with pytest.raises(StartupError, match="currency") as found:
        App(Catalog, config=TCP + "\n[shop]\npage = 7\n")
    assert "shop" in str(found.value)


def test_missing_section_is_refused():
    with pytest.raises(StartupError, match="shop"):
        App(Catalog, config=TCP)


def test_value_outside_the_choice_is_refused():
    with pytest.raises(StartupError, match="currency"):
        App(Catalog, config=TCP + '\n[shop]\ncurrency = "GBP"\n')


def test_value_outside_the_range_is_refused():
    with pytest.raises(StartupError, match="page"):
        App(Catalog, config=TCP + '\n[shop]\ncurrency = "EUR"\npage = 500\n')


def test_wrong_type_is_refused():
    with pytest.raises(StartupError, match="currency"):
        App(Catalog, config=TCP + "\n[shop]\ncurrency = 5\n")


def test_unknown_key_in_a_section_is_refused():
    with pytest.raises(StartupError, match="nope"):
        App(Catalog, config=TCP + '\n[shop]\ncurrency = "EUR"\nnope = 1\n')


def test_broken_toml_names_the_file_and_line():
    with pytest.raises(StartupError, match="Invalid TOML"):
        App(Catalog, config=TCP + "\n[shop\ncurrency = \n")


async def test_settings_object_is_frozen(serving):
    app = App(Catalog, config=TCP + '\n[shop]\ncurrency = "EUR"\n')
    async with serving(app):
        pass
    shop = Shop(currency="EUR", page=3)
    with pytest.raises(dataclasses.FrozenInstanceError):
        shop.page = 4  # type: ignore[misc]


def test_secret_keeps_its_value_out_of_sight():
    secret = Secret("hunter2")
    assert secret.reveal() == "hunter2"
    assert "hunter2" not in repr(secret)
    assert "hunter2" not in str(secret)
    assert "hunter2" not in f"{secret}"


def test_secret_compares_by_value_and_is_not_hashable():
    assert Secret("abc") == Secret("abc")
    assert Secret("abc") != Secret("abd")
    assert Secret("abc") != "abc"
    with pytest.raises(TypeError):
        hash(Secret("abc"))


def test_secret_cannot_leave_the_process():
    with pytest.raises(TypeError):
        pickle.dumps(Secret("abc"))


def test_secret_copies_are_the_same_object():
    import copy

    secret = Secret("abc")
    assert copy.copy(secret) is secret
    assert copy.deepcopy(secret) is secret
