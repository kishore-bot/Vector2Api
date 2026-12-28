"""The API page and what `/openapi.json` says about signing in, tags, `fresh=`,
answers and webhooks. Needs the modules `sqlite`, `login`, `openapi` and
`webhooks`."""

import json
import subprocess
import sys
from dataclasses import dataclass

import pytest
from conftest import TCP, file_app, make_tables

from vector2 import Caller, Created, NoContent, command, query, unit

pytest.importorskip("vector2.login")
pytest.importorskip("vector2.openapi")
webhooks = pytest.importorskip("vector2.webhooks")


@webhooks.outgoing("order.paid")
@dataclass
class OrderPaid:
    """An order is paid."""

    order: int


@unit(tag="Shop orders", about="What was bought.")
class Orders:
    @query(allow="orders:read")
    async def mine(self, caller: Caller) -> list[str]:
        return [caller.user_id]

    @command(allow="orders:write", fresh="5m", success=Created())
    @webhooks.sends(OrderPaid)
    async def pay(self) -> OrderPaid:
        return OrderPaid(1)

    @command(method="DELETE", path="/{id}", success=NoContent())
    async def drop(self, id: int) -> None:
        return None


@unit
class Notes:
    """Short texts.

    And more words."""

    @query(public=True)
    async def all(self) -> list[str]:
        return []


def config(folder, login: str = "", modules: str = '"login", ') -> str:
    text = TCP + f'[modules]\nuse = ["db", "sqlite", {modules}"openapi"]\n'
    text += f'[db]\nkind = "sqlite"\nname = "{(folder / "shop.db").as_posix()}"\n'
    return text + (f'[login]\ntenant = "acme"\n{login}' if "login" in modules else "")


async def document(serving, app, folder=None) -> tuple[dict, str, str]:
    if folder:
        await make_tables(app, folder)
    async with serving(app) as (client, _):
        made = (await client.call("GET", "/openapi.json")).json
        page = await client.call("GET", "/docs")
    assert page.status == 200
    return made, page.text, page.headers["content-security-policy"]


async def test_login_with_cookies_keys_and_dpop(tmp_path, serving):
    login = 'cookie = true\norigins = ["https://shop.example.com"]\napi_keys = true\ndpop = "optional"\n'
    app = file_app(tmp_path, config(tmp_path, login), Orders, Notes)
    made, page, policy = await document(serving, app, tmp_path)

    schemes = made["components"]["securitySchemes"]
    assert sorted(schemes) == ["apiKey", "bearer", "cookie", "dpop"]
    assert schemes["cookie"] == {**schemes["cookie"], "type": "apiKey", "in": "cookie", "name": "__Host-access"}
    assert schemes["dpop"]["scheme"] == "dpop"
    assert made["x-login"] == {"password": {"cookie": True, "dpop": "optional", "code": False}}

    mine = made["paths"]["/orders/mine"]["get"]
    assert {"cookie": ["orders:read"]} in mine["security"] and {"bearer": ["orders:read"]} in mine["security"]
    assert made["paths"]["/notes/all"]["get"]["security"] == []
    pay = made["paths"]["/orders/pay"]["post"]
    assert pay["x-fresh"] == 300 and pay["x-permission"] == "orders:write"
    assert "201" in pay["responses"] and "200" not in pay["responses"]
    assert "204" in made["paths"]["/orders/{id}"]["delete"]["responses"]

    assert made["tags"] == [
        {"name": "Shop orders", "description": "What was bought."},
        {"name": "Notes", "description": "Short texts."},
    ]
    assert mine["tags"] == ["Shop orders"]
    call = made["webhooks"]["order.paid"]["post"]
    assert call["summary"] == "An order is paid."
    assert made["components"]["schemas"]["Event.order.paid"]["properties"]["order"]["type"] == "integer"

    assert 'id="signin"' in page and "localStorage" not in page
    assert "script-src 'sha256-" in policy and "unsafe" not in policy


async def test_required_dpop_takes_no_plain_bearer_token(tmp_path, serving):
    app = file_app(tmp_path, config(tmp_path, 'dpop = "required"\n'), Orders)
    made, _, _ = await document(serving, app, tmp_path)
    assert sorted(made["components"]["securitySchemes"]) == ["dpop"]
    assert made["paths"]["/orders/mine"]["get"]["security"] == [{"dpop": ["orders:read"]}]


async def test_without_login_a_bearer_token_and_no_form(tmp_path, serving):
    app = file_app(tmp_path, config(tmp_path, modules=""), Notes, tokens={"a": Caller("acme", "ann")})
    made, _, _ = await document(serving, app)
    assert made["components"]["securitySchemes"] == {"bearer": {"type": "http", "scheme": "bearer"}}
    assert "x-login" not in made and "webhooks" not in made


APP = """
from vector2 import App, query, unit


@unit
class Orders:
    @query(allow="orders:read")
    async def mine(self) -> list[str]:
        return []


app = App(Orders)
"""


def test_the_export_knows_how_to_sign_in(tmp_path):
    """The export opens no database and no other module."""
    (tmp_path / "vector.toml").write_text(config(tmp_path, "api_keys = true\n"), encoding="utf-8")
    (tmp_path / "app.py").write_text(APP, encoding="utf-8")
    command = [sys.executable, "-m", "vector2", "api", "export", "--openapi", "made.json"]
    ran = subprocess.run(command, cwd=tmp_path, capture_output=True, text=True, timeout=120)
    assert ran.returncode == 0, ran.stdout + ran.stderr
    made = json.loads((tmp_path / "made.json").read_text(encoding="utf-8"))
    assert sorted(made["components"]["securitySchemes"]) == ["apiKey", "bearer"]


async def test_send_takes_an_object_of_an_outgoing_class(monkeypatch):
    asked = []

    async def ask(service, values, *_):
        asked.append((service, values))
        return "main" if service == "webhooks.open/1" else "id-1"

    async def transaction(_):
        return None

    monkeypatch.setattr(webhooks, "module_ask", ask)
    monkeypatch.setattr(webhooks.context, "transaction", transaction)
    monkeypatch.setattr(webhooks._loop, "asker", type("Asker", (), {"get": staticmethod(lambda: None)}))
    hooks = webhooks.Webhooks()
    assert await hooks.send(OrderPaid(7)) == "id-1"
    assert asked[-1][1][3:] == ("order.paid", b'{"order":7}')
    with pytest.raises(TypeError):
        await hooks.send(OrderPaid(7), {"order": 8})
    with pytest.raises(TypeError):
        await hooks.send(object())


def test_a_wrong_declaration_stops_at_once():
    with pytest.raises(Exception, match="dataclass"):
        webhooks.outgoing("a.b")(int)
    with pytest.raises(Exception, match="name an event"):
        webhooks.outgoing("a b")
    with pytest.raises(Exception, match="@outgoing"):
        webhooks.sends(int)


def test_a_tag_that_cannot_name_a_folder_stops_the_start(tmp_path):
    @unit(tag="a/b")
    class Bad:
        @query(public=True)
        async def all(self) -> list[str]:
            return []

    with pytest.raises(Exception, match='tag="a/b"'):
        file_app(tmp_path, config(tmp_path, modules=""), Bad)
