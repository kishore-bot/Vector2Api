"""Every model this process has defined. Ports use it to find Refs and to walk a graph."""

from vector2.data.model import Meta, Model, meta_of


def every_model() -> list[type[Model]]:
    """The models loaded in this process. Used to find the Refs that point at a model."""
    found: list[type[Model]] = []
    stack = list(Model.__subclasses__())
    while stack:
        model = stack.pop()
        if "__vector_model__" in vars(model):
            found.append(model)
        stack.extend(model.__subclasses__())
    return found


def metas_by_table() -> dict[str, Meta]:
    """The metadata of every defined model, by table name."""
    return {meta.table: meta for meta in (meta_of(model) for model in every_model())}
