"""The app of the database test. `vector test --database --app tests/database_run/shelf_app.py` creates the tables of
the models in this folder in a fresh PostgreSQL cluster, and runs the app on it."""

from vector2 import App, Model, command, key, query, unit
from vector2.data.db import Db


class Volume(Model):
    id: int = key()
    title: str


@unit
class Shelf:
    db: Db

    @command(public=True)
    async def add(self, id: int, title: str) -> Volume:
        return await self.db.add(Volume(id=id, title=title))

    @query(path="/{id}", public=True)
    async def one(self, id: int) -> Volume:
        return await self.db.get(Volume, id)


app = App(Shelf, config={"database": {"name": "shelf", "user": "app"}})
