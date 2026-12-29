"""The files of the app that no feature owns."""

SEED = '''import os

from vector2 import Conflict, Secret, on_start, unit
from vector2.login import Accounts

# A password of a test app that lives for one run.
PASSWORD = "$password"
TENANTS = $tenants


# A unit without routes: `@on_start` of a @service is never run.
@unit
class Seeder:
    """One clerk and one viewer for each tenant, at the first start of a run. Each
    worker tries; the first wins."""

    accounts: Accounts

    @on_start(timeout=120)
    async def seed(self) -> None:
        if os.environ.get("V2_HEAVY_SEED") != "1":
            return
        for number in range(TENANTS):
            tenant = f"t{number}"
            for role in ("clerk", "viewer"):
                try:
                    await self.accounts.create(
                        f"{role}-{tenant}", Secret(PASSWORD), permissions=[role], tenant=tenant)
                except Conflict:
                    pass
'''

APP = '''"""The app of the heavy test. Made by bench/heavy/make.py, seed $seed."""

from vector2 import App
from vector2.roles import Access

from core.access import Clerk, Viewer
from core.seed import Seeder
$imports

app = App(
$features    Seeder,
    provide=[Access(roles=[Clerk, Viewer])],
)
'''

CONFIG = '''[app]
name = "heavy"

[server]
host = "127.0.0.1"
port = $port
workers = $workers
http_tcp = true
cert = "certs/server.pem"
key = "certs/server.key"

[limits]
max_connections = 8192
tcp_connections = 4096
tcp_connections_per_address = 4096   # every client comes from this computer
max_live = 1024                      # streams are live connections

[modules]
use = ["db", "postgres", "login", "roles", "jobs", "events", "compression"]

[db]
kind = "postgres"
host = "$db_host"
name = "vector"
user = "vector"
pool = $pool
cache_bytes = 4194304                # full early, so it does not look like a leak

[login]
access = "2h"                        # a long run must not outlive its tokens
'''
