"""The real database path of `vector test --database`. Without `--database` these tests are skipped, because the app
uses `Db`. Tests in a class run in order: the second one shows what the run keeps between tests (see docs/dev/testing.md)."""

from shelf_app import app
from vector2.testing import TestApp, app_test, expect


@app_test(app)
class TestShelf:
    api: TestApp

    async def adds_a_volume_and_reads_it_back(self):
        expect(await self.api.call("Shelf.add", {"id": 1, "title": "Dune"})).success()
        expect(await self.api.call("Shelf.one", {"id": 1})).equals({"id": 1, "title": "Dune"})

    async def the_volume_of_the_test_before_is_still_there(self):
        expect(await self.api.call("Shelf.one", {"id": 1})).equals({"id": 1, "title": "Dune"})
