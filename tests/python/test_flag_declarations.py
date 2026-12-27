"""Flag declarations and startup wiring, with no database."""

import importlib.util
from pathlib import Path

import pytest
import vector2
from vector2 import App, StartupError, query, unit

if importlib.util.find_spec("vector2.flags") is None:
    folder = Path(__file__).resolve().parents[2] / "modules/background/flags/python/vector2"
    vector2.__path__.append(str(folder))

from vector2.flags import flags  # noqa: E402


def test_each_flag_needs_a_boolean_annotation_and_a_default():
    with pytest.raises(TypeError, match="bool annotation"):
        @flags
        class WrongType:
            search: str = "off"

    with pytest.raises(TypeError, match="default"):
        @flags
        class NoDefault:
            search: bool


def test_snapshot_defaults_are_declared_on_the_class():
    @flags
    class Rollout:
        search: bool = 25
        checkout: bool = False

    assert vars(Rollout)["__vector_flags__"] == {"search": 25, "checkout": False}
    with pytest.raises(AttributeError, match="administration route"):
        Rollout().search = True


def test_an_injected_flags_class_requires_its_module():
    @flags
    class LocalFlags:
        search: bool = True

    @unit
    class Shop:
        choices: LocalFlags

        @query(public=True)
        def enabled(self) -> bool:
            return self.choices.search

    with pytest.raises(StartupError, match="declares feature flags"):
        App(Shop, config="[server]\nhttp_tcp = true\n")


async def test_importing_flags_keeps_unrelated_apps_independent(serving):
    @flags
    class Unused:
        checkout: bool = False

    @unit
    class Home:
        @query(public=True)
        def alive(self) -> bool:
            return True

    async with serving(App(Home, config="[server]\nhttp_tcp = true\n")) as (client, _):
        reply = await client.call("GET", "/home/alive")
        assert reply.status == 200
        assert reply.json is True
