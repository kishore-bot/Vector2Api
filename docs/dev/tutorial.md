# 🧑‍🏫 Tutorial: a task app with login and roles

You build a small backend for a team. People sign up, write tasks and see only their own. The team lead sees all of them. It uses the login, the roles, the search, the sums and the pages of version 0.4.0, and SQLite, so you need no database server.

Every file on this page is run by a test of this repository (`tests/test_tutorial.py`), as it stands here.

> [!NOTE]
> You need version 0.4.0. It is a pre-release: see [how to install it](upgrade-to-0-4.md#install). Read [Getting started](getting-started.md) first if you are new.

## 1. Make the project

```sh
vector new tasks
cd tasks
rm -r features/hello tests/test_hello.py
mkdir -p features/tasks features/team shared
touch features/tasks/__init__.py features/team/__init__.py shared/__init__.py
```

`vector.toml`:

```toml
[app]
name = "tasks"

[server]
port = 8443
http_tcp = true          # HTTP/1.1 and HTTP/2 too, for any curl

[database]
kind = "sqlite"
name = "tasks.db"
```

## 2. The table

`features/tasks/models.py`:

```python
from datetime import datetime
from typing import Annotated

from vector2 import Model, key, now
from vector2.data.model import Searchable


class Task(Model, tenant=True):
    id: int = key()
    tenant_id: str
    owner: str                               # the id of a user
    title: Annotated[str, Searchable()]
    minutes: int = 0
    done: bool = False
    created: datetime = now()
```

`tenant=True` keeps teams apart: each read and write is limited to the tenant of the caller. `Searchable()` allows a text search.

## 3. Who may do what

`shared/roles.py`:

```python
from vector2 import AccessCan, Can, Role


class TaskCan(Can):
    READ = "tasks:read"
    WRITE = "tasks:write"
    SEE_ALL = "tasks:see-all"


class Member(Role):
    can = TaskCan.READ, TaskCan.WRITE


class Lead(Member):                          # everything of Member, and more
    can = TaskCan.SEE_ALL, AccessCan.MANAGE
```

A route names a permission, such as `TaskCan.READ`, and never a role. The roles stand in `shared/`, because more than one feature uses them.

`features/tasks/rules.py`:

```python
from vector2 import Caller, rule

from features.tasks.models import Task
from shared.roles import TaskCan


@rule(TaskCan.READ, TaskCan.WRITE)
class OwnTasks:
    def only(self, user: Caller):
        return user.can(TaskCan.SEE_ALL) or Task.owner == user.user_id
```

`only` answers "which rows does this user see?". `True` means all of them. It is added to every read and write of `Task` in the routes that need these permissions, so no route can forget it.

## 4. What goes in and out

`features/tasks/schemas.py`:

```python
from dataclasses import dataclass
from typing import Annotated

from vector2 import MaxLen, MinLen, Range
from vector2.data.group import CountRows, Sum

from features.tasks.models import Task


@dataclass
class NewTask:
    title: Annotated[str, MinLen(1), MaxLen(200)]
    minutes: Annotated[int, Range(0, 6000)] = 0


@dataclass
class OwnerTotal:
    owner: str                               # no mark: a group column
    tasks: Annotated[int, CountRows()]
    minutes: Annotated[int, Sum(Task.minutes)]
```

Bodies and answers are always classes. The engine checks the limits before your code runs.

## 5. The routes

`features/tasks/unit.py`:

```python
from vector2 import Caller, Db, Select, command, query, unit
from vector2.data.paging import Page

from features.tasks.models import Task
from features.tasks.schemas import NewTask, OwnerTotal
from shared.roles import TaskCan


@unit
class Tasks:
    db: Db

    @command(path="/", allow=TaskCan.WRITE)
    async def add(self, user: Caller, new: NewTask) -> Task:
        return await self.db.add(Task(owner=user.user_id, title=new.title, minutes=new.minutes))

    @query(path="/", allow=TaskCan.READ, etag=True)
    async def mine(self, after: str | None = None) -> Page[Task]:
        return await self.db.page(Select(Task).newest(), size=20, after=after)

    @query(path="/search", allow=TaskCan.READ)
    async def search(self, words: str) -> list[Task]:
        return await self.db.all(Select(Task).where(Task.title.search(words, ranked=True)).limit(20))

    @query(path="/totals", allow=TaskCan.SEE_ALL)
    async def totals(self) -> list[OwnerTotal]:
        return await self.db.group(OwnerTotal, Select(Task))

    @command(path="/{id}/done", allow=TaskCan.WRITE)
    async def finish(self, task: Task) -> Task:
        return await self.db.update(task, done=True)
```

| Route | What it shows |
| --- | --- |
| `POST /tasks` | `new: NewTask` is the JSON body, `user: Caller` is the verified user |
| `GET /tasks` | 20 rows, the total and a `next` for the following page. `etag=True` answers 304 when nothing changed |
| `GET /tasks/search?words=red` | The best match first |
| `GET /tasks/totals` | One row per owner, added up by the database |
| `POST /tasks/{id}/done` | `task: Task` with `{id}` in the path loads the row. The task of somebody else is a 404 |

## 6. The team

`features/team/unit.py`:

```python
from contextlib import suppress

from vector2 import Access, AccessCan, Conflict, command, provider, unit
from vector2.login import Membership, SignUp, User

from shared.roles import Lead


@provider
class TeamMembership(Membership):
    access: Access

    async def tenant(self, new: SignUp) -> str:
        return "acme"

    async def joined(self, user: User) -> None:
        with suppress(Conflict):             # somebody is the lead already
            await self.access.first_admin(user.tenant, user.id, Lead)

    async def permissions(self, user: User) -> list[str]:
        return ["member"]


@unit
class Team:
    access: Access

    @command(path="/{user}/{role}", allow=AccessCan.MANAGE)
    async def give(self, user: str, role: str) -> None:
        await self.access.give(user, role)
```

`Membership` decides what happens with a new user. Here everybody joins the team `acme`, the first one becomes the lead, and all are members. In a real app you check an invite in `tenant`, because anybody can sign up: see [Login](login.md#who-gets-which-tenant).

A lead can make somebody else a lead while the app runs. Nobody can give more than they have.

## 7. Put it together

`app.py`:

```python
from vector2 import Access, App, Rate, StoredRoles, provider
from vector2.login import Login, SignIn
from vector2.web.health import HealthRoutes

from features.tasks.rules import OwnTasks
from features.tasks.unit import Tasks
from features.team.unit import Team, TeamMembership
from shared.roles import Lead, Member


@provider
def access() -> Access:
    return Access(roles=[Member, Lead], rules=[OwnTasks], stored=StoredRoles(), rate=Rate(300, per="minute"))


@provider
def login() -> Login:
    return Login(sign_up=True, api_keys=True)


def make(config="vector.toml") -> App:
    return App(Tasks, Team, SignIn, HealthRoutes, provide=[access, login, TeamMembership], config=config)


app = make()
```

`make` is a function so that the test can give it another database. `HealthRoutes` adds `/live` and `/ready`.

`tables.py`:

```python
import asyncio

from vector2 import StoredRoles
from vector2.config.settings import Config
from vector2.data.db import open_db
from vector2.login.stored import MODELS

from features.tasks.models import Task


async def make_tables(source="vector.toml") -> None:
    async with open_db(Config(source).database) as db:
        await db.create_tables(Task, *MODELS, *StoredRoles.models)


if __name__ == "__main__":
    asyncio.run(make_tables())
```

On PostgreSQL you do not need `tables.py`: use `vector db generate` and `vector db apply`.

## 8. Run it

```sh
python tables.py        # once
vector docs app.py      # writes docs/api.md again, for the new routes
vector check            # finds mistakes without a start
vector dev
```

In dev the app makes a signing key for this run. Each time it starts again, also after a changed file, log in again. To keep the key, see [Login](login.md#one-file).

In a second terminal, in the same folder:

```sh
export CURL_CA_BUNDLE=.vector/cert.pem
U=https://localhost:8443
J="content-type: application/json"

curl $U/auth/sign-up -H "$J" -d '{"username":"ann","password":"correct horse battery"}'
```

Real output, with the tokens cut short:

```text
{"expires_in":900,"access_token":"eyJhbGciOi...","refresh_token":"23fe53f8..."}
```

Do the same for `ben`. Keep the two access tokens in `ANN` and `BEN`, then:

```sh
curl $U/tasks -H "authorization: Bearer $BEN" -H "$J" -d '{"title":"Buy red paint","minutes":30}'
curl $U/tasks -H "authorization: Bearer $ANN" -H "$J" -d '{"title":"Call the bank","minutes":10}'
curl $U/tasks -H "authorization: Bearer $BEN"
curl $U/tasks/totals -H "authorization: Bearer $BEN"
curl $U/tasks/totals -H "authorization: Bearer $ANN"
curl -X POST $U/tasks/2/done -H "authorization: Bearer $BEN"
```

Real output, one line for each call (the first two are left out, and ids and times are cut short):

```text
{"items":[{"id":1,"tenant_id":"acme","owner":"bd32ea1e...","title":"Buy red paint","minutes":30,"done":false,"created":"2026-12-25T..."}],"next":null,"total":1}
{"error":{"code":"E_FORBIDDEN","message":"request the permission required for this operation"}}
[{"owner":"6eaf4fb9...","tasks":1,"minutes":10},{"owner":"bd32ea1e...","tasks":1,"minutes":30}]
{"error":{"code":"E_NOT_FOUND","message":"there is no such Task"}}
```

Ben sees one task and may not see the totals. Ann is the lead and sees both. For Ben, the task of Ann does not exist.

## 9. Test it

`tests/test_tasks.py`:

```python
import asyncio
import secrets

from app import make
from tables import make_tables
from vector2.testing import TestApp


async def token(api: TestApp, name: str) -> str:
    body = {"username": name, "password": secrets.token_urlsafe(16)}
    return (await api.call("SignIn.sign_up", data=body)).json["access_token"]


async def everybody_sees_their_own_tasks(config) -> None:
    await make_tables(config)
    async with TestApp(make(config)) as api:
        ann, ben = await token(api, "ann"), await token(api, "ben")      # the first one is the lead
        for who in (ann, ben):
            assert (await api.call("Tasks.add", data={"title": "Tea", "minutes": 5}, token=who)).status == 200
        assert (await api.call("Tasks.mine", token=ben)).json["total"] == 1
        assert (await api.call("Tasks.mine", token=ann)).json["total"] == 2
        assert (await api.call("Tasks.totals", token=ben)).status == 403
        assert (await api.call("Tasks.finish", {"id": 1}, token=ben)).status == 404     # a task of ann
        assert (await api.call("Tasks.finish", {"id": 2}, token=ben)).json["done"] is True


def test_everybody_sees_their_own_tasks(tmp_path):
    config = {"database": {"kind": "sqlite", "name": str(tmp_path / "test.db")}}
    # Windows needs this loop. Elsewhere it is the usual one.
    asyncio.run(everybody_sees_their_own_tasks(config), loop_factory=asyncio.SelectorEventLoop)
```

```sh
pip install pytest
python -m pytest
```

The test starts the real server on a free port, with an empty database in a temporary folder.

## Before you go live

- Make the keys: `vector secrets set login.key`. Other flavors than `dev` do not start without it.
- Take PostgreSQL. SQLite is one file on one computer, and its search reads every row.
- Behind a proxy, name it in [`[proxy]`](routing-and-web.md#-the-clients-address). Else all users share one rate limit.
- For a website, use cookies instead of tokens in the page: [Cookies](login.md#cookies).
- Close the sign-up or check an invite.
