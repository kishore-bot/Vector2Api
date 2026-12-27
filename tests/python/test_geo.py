"""Shapes and OGC API Features against a real PostGIS. VECTOR2_TEST_GEO_DB holds
the `[db]` lines of vector.toml for it, with `kind = "postgres"` and
`migrate = "start"`, on a database that is empty; without it the test is
skipped."""

import asyncio
import http.client
import importlib.util
import json
import os
import pathlib
import ssl
import sys

import pytest
import vector2

_ROOT = pathlib.Path(__file__).resolve().parents[2]
_FOLDER = str(_ROOT / "modules" / "connect" / "geo" / "python" / "vector2")
if importlib.util.find_spec("vector2.geo") is None and _FOLDER not in vector2.__path__:
    vector2.__path__.append(_FOLDER)

from vector2 import App, Caller, _loop, command, unit  # noqa: E402
from vector2.db import Model, add, db, key  # noqa: E402
from vector2.geo import Geo, Line, Point  # noqa: E402

DATABASE = os.environ.get("VECTOR2_TEST_GEO_DB", "")
TOKENS = {
    "acme": Caller("acme", "u1", ("parks:read",)),
    "globex": Caller("globex", "u2", ("parks:read",)),
    "plain": Caller("acme", "u3", ()),
}


class GeoPark(Model, tenant=True):
    id: int = key()
    tenant_id: str
    name: str


@unit(path="/")
class Parks:
    geo: Geo

    @db
    def create(self, name: str) -> GeoPark:
        return add(GeoPark(name=name))

    @command(path="/parks")
    async def place(self, name: str, lon: float, lat: float) -> int:
        park = await self.create(name)
        # In the transaction of the command: the new row is not committed yet.
        assert await self.geo.put("parks", park.id, Point.at(lon, lat))
        return park.id

    @command(path="/broken")
    async def broken(self, park: int) -> bool:
        return await self.geo.put("parks", park, Line([[0.0, 0.0]]))


def _app(folder: pathlib.Path) -> App:
    config = (f'[server]\nhttp_tcp = true\n{DATABASE}\n[modules]\nuse = ["db", "postgres", "geo"]\n'
              '[geo]\nogc = "/ogc"\nmost = 2\n[geo.parks]\nkind = "geo"\ntable = "geo_parks"\ncolumn = "shape"\n'
              'shape = "point"\nproperties = ["name"]\npublish = true\nallow = "parks:read"\n')
    (folder / "vector.toml").write_text(config)
    (folder / "make_app.py").write_text(
        "from vector2 import App\n\n\ndef make(unit, tokens):\n    return App(unit, tokens=tokens)\n")
    spec = importlib.util.spec_from_file_location("make_app", folder / "make_app.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module.make(Parks, TOKENS)


def _ask(port: int, method: str, path: str, token: str | None, body: object = None) -> tuple[int, object]:
    context = ssl.create_default_context()
    context.check_hostname, context.verify_mode = False, ssl.CERT_NONE
    connection = http.client.HTTPSConnection("127.0.0.1", port, context=context, timeout=10)
    headers = {"content-type": "application/json"}
    if token:
        headers["authorization"] = f"Bearer {token}"
    try:
        connection.request(method, path, None if body is None else json.dumps(body), headers)
        answer = connection.getresponse()
        raw = answer.read()
        return answer.status, json.loads(raw) if raw else None
    finally:
        connection.close()


class _Migrate:
    """The one job of `vector2 migrate`, as the engine gives it to `_command`."""

    jobs = [("db.command/1", "", ["migrate"])]

    def __init__(self) -> None:
        self.left = list(self.jobs)

    def next(self):
        return self.left.pop(0) if self.left else None

    def done(self, code: int, text: str) -> None:
        assert code == 0, text


async def _whole_way(app: App) -> None:
    async with app.serve(port=0) as server:
        async def ask(method, path, token, body=None):
            return await asyncio.to_thread(_ask, server.port, method, path, token, body)

        ids = []
        for at in range(3):
            status, park = await ask("POST", f"/parks?name=p{at}&lon={10 + at}&lat=50", "acme")
            assert status == 200, park
            ids.append(park)
        items = "/ogc/collections/parks/items"
        assert (await ask("GET", items, None))[0] == 401
        assert (await ask("GET", items, "wrong"))[0] == 401
        assert (await ask("GET", items, "plain"))[0] == 403

        status, page = await ask("GET", items + "?limit=100", "acme")
        assert status == 200 and page["numberReturned"] == 2, page
        (following,) = [link["href"] for link in page["links"] if link["rel"] == "next"]
        status, page = await ask("GET", following, "acme")
        assert [feature["id"] for feature in page["features"]] == ids[2:]
        assert [link["rel"] for link in page["links"]] == ["self"]

        status, box = await ask("GET", items + "?bbox=9.5,49,10.5,51", "acme")
        assert status == 200 and [feature["properties"] for feature in box["features"]] == [{"name": "p0"}], box
        assert box["features"][0]["geometry"] == {"type": "Point", "coordinates": [10, 50]}

        # Another tenant: no rows, no next link, and no single row by its key.
        status, other = await ask("GET", items, "globex")
        assert status == 200 and other["features"] == [] and [link["rel"] for link in other["links"]] == ["self"]
        assert (await ask("GET", f"{items}/{ids[0]}", "globex"))[0] == 404
        assert (await ask("GET", f"{items}/{ids[0]}", "acme"))[0] == 200

        assert (await ask("GET", items + "?bbox=1,2,3,4)%3BDROP%20TABLE%20geo_parks", "acme"))[0] == 400
        assert (await ask("GET", items + "?filter=1%3D1", "acme"))[0] == 400
        assert (await ask("POST", f"/broken?park={ids[0]}", "acme"))[0] == 422


@pytest.mark.skipif(not DATABASE, reason="VECTOR2_TEST_GEO_DB is not set")
def test_shapes_of_one_tenant(tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    factory = asyncio.SelectorEventLoop if sys.platform == "win32" else None
    # `vector2 migrate`, in this process: `migrate = "start"` counts for `vector2 run`.
    asyncio.run(_loop._command(_app(tmp_path), _Migrate(), str(tmp_path), "dev"), loop_factory=factory)
    asyncio.run(_whole_way(_app(tmp_path)), loop_factory=factory)
