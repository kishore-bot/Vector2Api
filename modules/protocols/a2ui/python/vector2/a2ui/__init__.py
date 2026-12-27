"""Typed declarations for an experimental A2UI 1.0 surface."""

from dataclasses import dataclass

from vector2 import _engine

__all__ = ["Button", "Column", "Image", "Row", "Surface", "Text", "surface"]


@dataclass(frozen=True, slots=True)
class Text:
    id: str
    text: str

    def _cell(self):
        return ("Text", self.id, self.text, "")


@dataclass(frozen=True, slots=True)
class Image:
    id: str
    url: str
    alt: str = ""

    def _cell(self):
        return ("Image", self.id, self.url, self.alt)


@dataclass(frozen=True, slots=True)
class Button:
    id: str
    label: str
    action: str

    def _cell(self):
        return ("Button", self.id, self.label, self.action)


@dataclass(frozen=True, slots=True)
class Row:
    id: str
    children: tuple[str, ...]

    def _cell(self):
        return ("Row", self.id, self.children, "")


@dataclass(frozen=True, slots=True)
class Column:
    id: str
    children: tuple[str, ...]

    def _cell(self):
        return ("Column", self.id, self.children, "")


@dataclass(frozen=True, slots=True)
class Surface:
    """A validated createSurface wire message."""

    wire: str


def surface(
    id: str, components: tuple[Text | Image | Button | Row | Column, ...], *,
    operations: tuple[str, ...] = (), image_hosts: tuple[str, ...] = (),
) -> Surface:
    """Build a Basic Catalog surface in a request or command using the A2UI module."""
    args = (id, tuple(component._cell() for component in components), operations, image_hosts)
    return Surface(_engine.module_call("a2ui.surface/1", args))
