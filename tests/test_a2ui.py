"""P54 A2UI: descriptions are validated data. No script, no handlers, no unknown parts."""

import pytest

from vector2.protocols.a2ui import A2UIError, MAX_BYTES, validate

OPS = {"items.list", "items.add"}


def tree(*children):
    return {"root": {"component": "Column", "children": list(children)}}


def test_valid_tree_is_returned_as_a_normalised_copy():
    source = tree({"component": "Text", "text": "Hello"},
                  {"component": "Image", "url": "https://img.example/a.png", "alt": "A"},
                  {"component": "Row", "children": [
                      {"component": "Button", "label": "Refresh", "action": "items.list"}]})
    checked = validate(source, operations=OPS)
    assert checked["root"]["children"][0] == {"component": "Text", "text": "Hello"}
    assert checked["root"]["children"][2]["children"][0]["action"] == "items.list"
    assert checked is not source


@pytest.mark.parametrize("bad", [
    {"component": "Script", "text": "x"},                     # unknown component
    {"component": "Text", "text": "x", "onclick": "go()"},    # handler key
    {"component": "Text", "text": "x", "script": "alert(1)"}, # script key
    {"component": "Text", "text": "x", "html": "<b>x</b>"},   # raw markup key
    {"component": "Text", "text": "x", "href": "https://x.example"},
    {"component": "Text", "text": "x", "src": "https://x.example/a.png"},
    {"component": "Text", "text": "x", "style": {"x": 1}},    # non-scalar value
    {"component": "Text", "text": 5},                         # wrong type
    {"component": "Text", "text": "x" * 2001},                # too long
    {"component": "Text", "text": "x", "children": [{"component": "Text", "text": "y"}]},
])
def test_text_nodes_refuse_handlers_markup_and_unknown_fields(bad):
    with pytest.raises(A2UIError):
        validate(tree(bad), operations=OPS)


def test_images_must_be_https_without_credentials():
    for url in ("http://img.example/a.png", "javascript:alert(1)", "https://u:p@img.example/a.png", "data:image/png;base64,AA"):
        with pytest.raises(A2UIError):
            validate(tree({"component": "Image", "url": url}), operations=OPS)


def test_buttons_may_only_name_exposed_operations():
    with pytest.raises(A2UIError):
        validate(tree({"component": "Button", "label": "Wipe", "action": "admin.wipe"}), operations=OPS)
    with pytest.raises(A2UIError):
        validate(tree({"component": "Button", "label": "Go"}), operations=OPS)
    with pytest.raises(A2UIError):
        validate(tree({"component": "Button", "label": "Go", "action": "items.list"}))  # no operations exposed


def test_nesting_and_node_counts_are_bounded():
    deep = {"component": "Text", "text": "leaf"}
    for _ in range(6):
        deep = {"component": "Column", "children": [deep]}
    with pytest.raises(A2UIError):
        validate({"root": deep}, operations=OPS)
    wide = tree(*[{"component": "Text", "text": "x"} for _ in range(100)])
    with pytest.raises(A2UIError):
        validate(wide, operations=OPS)


def test_size_and_shape_limits():
    with pytest.raises(A2UIError):
        validate({"root": {"component": "Text", "text": "x" * MAX_BYTES}}, operations=OPS)
    with pytest.raises(A2UIError):
        validate({"component": "Text", "text": "x"}, operations=OPS)       # no root key
    with pytest.raises(A2UIError):
        validate({"root": {"component": "Text", "text": "x"}, "extra": 1}, operations=OPS)
    with pytest.raises(A2UIError):
        validate({"root": {"component": "Text", "text": float("nan")}}, operations=OPS)
    with pytest.raises(A2UIError):
        validate({"root": {"component": "Text", "text": "x", "children": "no"}}, operations=OPS)
