"""Two jobs for bench.py, run with the Python that has vector2 installed, from the work folder:

  vector2_host.py seed ROWS    make the table of app.Item and fill it (drops it first)
  vector2_host.py serve PORT   serve app.py on the Python host on PORT ([server] of vector.toml
                               gives the host, certificate, key, http_tcp and loop)
"""

import asyncio
import sys
from pathlib import Path

sys.path.insert(0, str(Path.cwd()))

from app import Item, app  # noqa: E402  (app.py of the work folder)


async def seed(rows: int) -> None:
    from vector2 import query
    from vector2.data.db import open_db

    async with open_db(app._config.database) as db:
        await db._run("DROP TABLE IF EXISTS items", [])
        await db.create_tables(Item)
        # Row i is ("item i", i * 7 % 1000), with id i: bench.py checks the answers against that.
        await db._run("INSERT INTO items (name, price) SELECT 'item ' || i, i * 7 % 1000 "
                      "FROM generate_series(1, $1::int) AS i ORDER BY i", [rows])
        last = await db.first(query(Item).newest())
        if last is None or (last.id, last.name, last.price) != (rows, f"item {rows}", rows * 7 % 1000):
            raise SystemExit(f"seed: the last row is {last!r}")
        print(f"seeded {rows} rows", flush=True)


def main() -> None:
    if sys.argv[1:2] == ["seed"]:
        asyncio.run(seed(int(sys.argv[2])))
    elif sys.argv[1:2] == ["serve"] and len(sys.argv) == 3:
        server = app._config.server
        app.run(server.host, int(sys.argv[2]), cert=server.cert, key=server.key)
    else:
        sys.exit(__doc__)


if __name__ == "__main__":
    main()
