"""Every circle is found early, shown with its path and comes with ways out."""

import json
import os
import subprocess
import sys

import pytest

from test_borders import TOML, check, problems, project, unit


def found(done, code: str) -> list[dict]:
    return [one for one in problems(done) if one["code"] == code]


def only(done, code: str, level: str, path: str) -> dict:
    (one,) = found(done, code)
    assert one["level"] == level, one
    assert path in one["text"], one["text"]
    assert one["why"] and one["ideas"] and one["fix"] == one["ideas"][0], one
    return one


def orders(body: str) -> dict[str, str]:
    return {"features/orders/unit.py": unit("orders") + body}


def test_objects_that_need_each_other_stop_with_places(tmp_path):
    two = """

from vector2 import service


@service
class First:
    second: "Second"


@service
class Second:
    first: First


@unit
class Uses:
    first: First

    @query(public=True)
    def one(self) -> int:
        return 1
"""
    files = orders(two)
    files["features/orders/__init__.py"] = (
        "from vector2 import Feature\n\nfrom .unit import Orders, Uses\n\norders = Feature(Orders, Uses)\n"
    )
    done = check(project(tmp_path, files), "--json")
    assert done.returncode == 1
    one = only(done, "circle.objects", "error", "First -> Second -> First")
    assert one["at"]["file"] == "features/orders/unit.py"


def test_services_of_a_split_app_that_need_each_other_are_a_warning(tmp_path):
    feature = "from vector2 import Feature\n\nfrom .unit import {0}\n\n{1} = Feature({0}, needs=(\"{2}\",))\n"
    files = {
        "features/orders/__init__.py": feature.format("Orders", "orders", "payments"),
        "features/payments/__init__.py": feature.format("Payments", "payments", "orders"),
    }
    toml = TOML + '[shape]\nkind = "services"\n[services.shop]\nfeatures = ["orders"]\nurl = "https://a:1"\n'
    toml += '[services.money]\nfeatures = ["payments"]\nurl = "https://b:1"\n'
    done = check(project(tmp_path, files, toml), "--json")
    one = only(done, "circle.services", "warning", "shop -> money -> shop")
    assert one["at"]["file"] == "vector.toml"
    assert done.returncode == 0, done.stderr


IMPORTS = {
    "features/orders/a.py": "from features.orders import b\n",
    "features/orders/b.py": "from features.orders import a\n",
    "features/orders/unit.py": unit("orders", "from features.orders import a\n"),
}


def test_files_that_import_each_other_are_a_warning(tmp_path):
    done = check(project(tmp_path, IMPORTS), "--json")
    one = only(done, "circle.imports", "warning", "features.orders.a -> features.orders.b -> features.orders.a")
    assert one["at"] == {"file": "features/orders/a.py", "line": 1, "column": 1}
    assert done.returncode == 0, done.stderr


@pytest.mark.parametrize(
    "line",
    [
        "def later():\n    from features.orders import a\n",
        "from typing import TYPE_CHECKING\nif TYPE_CHECKING:\n    from features.orders import a\n",
        "lazy from features.orders import a\n",
    ],
)
def test_an_import_that_does_not_run_makes_no_circle(tmp_path, line):
    done = check(project(tmp_path, IMPORTS | {"features/orders/b.py": line}), "--json")
    assert found(done, "circle.imports") == []


@pytest.mark.parametrize("comment, left", [("# vector2: allow circle.imports both are small", 0), ("# vector2: allow circle.imports", 1)])
def test_only_a_comment_with_a_reason_allows_a_warning(tmp_path, comment, left):
    files = IMPORTS | {"features/orders/a.py": f"{comment}\nfrom features.orders import b\n"}
    done = check(project(tmp_path, files), "--json")
    assert len(found(done, "circle.imports")) == left


def test_a_circle_that_breaks_the_import_shows_its_path(tmp_path):
    files = {
        "features/orders/a.py": "from features.orders.b import B\nA = 1\n",
        "features/orders/b.py": "from features.orders.a import A\nB = 1\n",
        "features/orders/unit.py": unit("orders", "from features.orders import a\n"),
    }
    done = check(project(tmp_path, files), "--json")
    assert done.returncode == 1
    one = only(done, "circle.imports", "error", "features.orders.a -> features.orders.b -> features.orders.a")
    assert one["at"]["file"] == "features/orders/a.py"


def test_vector2_dev_shows_the_path_of_an_import_circle(tmp_path):
    files = {
        "features/orders/a.py": "from features.orders.b import B\nA = 1\n",
        "features/orders/b.py": "from features.orders.a import A\nB = 1\n",
        "features/orders/unit.py": unit("orders", "from features.orders import a\n"),
    }
    folder = project(tmp_path, files)
    command = [sys.executable, "-m", "vector2", "dev", "app.py"]
    # `dev` keeps watching after a version that does not load, so it is ended.
    with pytest.raises(subprocess.TimeoutExpired) as ended:
        subprocess.run(command, cwd=folder, capture_output=True, timeout=20)
    said = (ended.value.stderr or b"").decode()
    assert "features.orders.a -> features.orders.b -> features.orders.a" in said, said
    assert "idea:" in said, said


def models(body: str) -> dict[str, str]:
    head = "from typing import Annotated\n\nfrom vector2.db import Model, Ref, key\n\n\n"
    return {"features/orders/models.py": head + body, "features/orders/unit.py": unit("orders", "from . import models\n")}


PAIR = """class Order(Model):
    id: int = key()
    payment_id: Annotated[{0}, Ref("Payment"{2})]


class Payment(Model):
    id: int = key()
    order_id: Annotated[{1}, Ref(Order{2})]
"""


@pytest.mark.parametrize(
    "first, second, extra, code, level",
    [
        ("int", "int", "", "circle.models", "error"),
        ("int | None", "int", "", None, None),
        ("int | None", "int | None", ', on_delete="cascade"', "circle.cascade", "warning"),
    ],
)
def test_models_that_need_each_other(tmp_path, first, second, extra, code, level):
    pytest.importorskip("vector2.db")
    done = check(project(tmp_path, models(PAIR.format(first, second, extra))), "--json")
    if code is None:
        assert found(done, "circle.models") == [] and found(done, "circle.cascade") == []
        return
    one = only(done, code, level, "Order -> Payment -> Order")
    assert one["at"] == {"file": "features/orders/models.py", "line": 8, "column": 1}
    if code == "circle.cascade":
        assert one["ideas"][0]["edits"][0]["new_text"] == '"restrict"'


def test_a_model_that_must_point_at_itself_stops_but_a_tree_is_fine(tmp_path):
    pytest.importorskip("vector2.db")
    body = """class Node(Model):
    id: int = key()
    parent_id: Annotated[int, Ref("Node")]


class Comment(Model):
    id: int = key()
    parent_id: Annotated[int | None, Ref("Comment", on_delete="cascade")] = None
"""
    done = check(project(tmp_path, models(body)), "--json")
    only(done, "circle.models", "error", "Node -> Node")
    assert found(done, "circle.cascade") == []


def test_check_draws_the_graph_with_circles_marked(tmp_path):
    done = check(project(tmp_path, IMPORTS), "--graph")
    assert "flowchart LR" in done.stdout and "== circle ==>" in done.stdout


EVENTS = """from dataclasses import dataclass

from vector2 import Send, command, event, service, unit
from vector2.events import listen


@event(durable=True)
@dataclass
class Placed:
    order: int


@event(durable=True)
@dataclass
class Paid:
    order: int


@service
class Payments:
    paid: Send[Paid]

    async def take(self, order: int) -> None:
        await self.paid(Paid(order))


@unit
class Orders:
    placed: Send[Placed]
    payments: Payments

    @command(public=True)
    async def place(self, order: int) -> int:
        await self.placed(Placed(order))
        return order

    @listen
    async def charge(self, event: Placed) -> None:
        await self.payments.take(event.order)
"""


@pytest.mark.parametrize(
    "back, circles",
    [("", 0), ("\n    @listen\n    async def again(self, event: Paid) -> None:\n        await self.placed(Placed(event.order))\n", 1)],
)
def test_events_that_may_send_each_other_are_a_warning(tmp_path, back, circles):
    if not os.environ.get("VECTOR2_TEST_EVENTS"):
        pytest.skip("VECTOR2_TEST_EVENTS is not set")
    # As `test_events.py`: the lines of [db] come from the environment.
    database = os.environ.get("VECTOR2_TEST_DB_CONFIG", "")
    toml = TOML + f'[modules]\nuse = ["postgres", "events"]\n[db]\n{database}\n'
    done = check(project(tmp_path, {"features/orders/unit.py": EVENTS + back}, toml), "--json")
    # `charge` sends `Paid`, not `Placed`, although its unit also sends `Placed`.
    assert len(found(done, "circle.events")) == circles, done.stdout
    if circles:
        only(done, "circle.events", "warning", "Placed -> Paid -> Placed")
    assert done.returncode == 0, done.stderr


def test_the_same_method_name_on_two_objects_is_told_apart(tmp_path):
    if not os.environ.get("VECTOR2_TEST_EVENTS"):
        pytest.skip("VECTOR2_TEST_EVENTS is not set")
    other = EVENTS.replace(
        "    payments: Payments\n\n    @command",
        "    payments: Payments\n    books: \"Books\"\n\n    @command",
    ).replace("await self.payments.take(event.order)", "await self.books.take(event.order)")
    other += "\n\n@service\nclass Books:\n    async def take(self, order: int) -> None:\n        pass\n"
    # `Payments.take` sends, `Books.take` does not, and only that one is called.
    back = "\n    @listen\n    async def again(self, event: Paid) -> None:\n        await self.placed(Placed(event.order))\n"
    other = other.replace("\n\n@service\nclass Books:", back + "\n\n@service\nclass Books:")
    database = os.environ.get("VECTOR2_TEST_DB_CONFIG", "")
    toml = TOML + f'[modules]\nuse = ["postgres", "events"]\n[db]\n{database}\n'
    done = check(project(tmp_path, {"features/orders/unit.py": other}, toml), "--json")
    assert found(done, "circle.events") == [], done.stdout


LEFT_OVER = """import sys
import types
from typing import Annotated

from vector2.db import Model, Ref, key

module = types.ModuleType("gone")
sys.modules["gone"] = module
exec(
    "from typing import Annotated\\n"
    "from vector2.db import Model, Ref, key\\n"
    "class A(Model):\\n    id: int = key()\\n    b: Annotated[int, Ref('B')]\\n"
    "class B(Model):\\n    id: int = key()\\n    a: Annotated[int, Ref(A)]\\n",
    module.__dict__,
)
del sys.modules["gone"]
"""


def test_models_of_a_module_that_is_gone_do_not_stop_the_app(tmp_path):
    pytest.importorskip("vector2.db")
    files = {"features/orders/unit.py": unit("orders", "from . import left\n"), "features/orders/left.py": LEFT_OVER}
    done = check(project(tmp_path, files), "--json")
    assert found(done, "circle.models") == [], done.stdout


JOBS = """from dataclasses import dataclass

from vector2 import Send, command, event, service, unit
from vector2.events import listen
from vector2.jobs import job, saga, step


@event(durable=True)
@dataclass
class Placed:
    order: int


@unit
class Orders:
    placed: Send[Placed]

    @command(public=True)
    async def place(self, order: int) -> int:
        await self.a.later(order)
        return order
"""


def job_of(name: str, body: str) -> str:
    return f"\n    @job\n    async def {name}(self, order: int) -> None:\n        {body}\n"


def saga_of(body: str) -> str:
    """A saga whose second step runs `body`."""
    return f"""

@saga
@service
class Checkout:
    @job
    async def again(self, order: int) -> None:
        await self.first.start(order)

    @step(undo=None)
    async def first(self, order: int) -> None:
        pass

    @step(undo=None)
    async def second(self, order: int) -> None:
        {body}
"""


def jobs_app(tmp_path, source: str):
    if not os.environ.get("VECTOR2_TEST_EVENTS"):
        pytest.skip("VECTOR2_TEST_EVENTS is not set")
    database = os.environ.get("VECTOR2_TEST_DB_CONFIG", "")
    toml = TOML + f'[modules]\nuse = ["postgres", "events", "jobs"]\n[db]\n{database}\n'
    done = check(project(tmp_path, {"features/orders/unit.py": source}, toml), "--json")
    assert done.returncode == 0, done.stderr + done.stdout
    return done


@pytest.mark.parametrize(
    "jobs, path",
    [
        (job_of("a", "await self.b.later(order)") + job_of("b", "await self.a.later(order)"),
         "Orders.a -> Orders.b -> Orders.a"),
        (job_of("a", 'await self.b.options(after="1m").later(order)') + job_of("b", "await self.a.later(order)"),
         "Orders.a -> Orders.b -> Orders.a"),
        (job_of("a", "await self.b.batch([(order,)], then=self.c)") + job_of("b", "pass")
         + job_of("c", "await self.a.later(order)"), "Orders.a -> Orders.c -> Orders.a"),
        # A direct call of a job runs it here, also next to a `.later` of it.
        (job_of("a", "await self.b(order)\n        await self.b.later(order)")
         + job_of("b", "await self.a.later(order)"), "Orders.a -> Orders.b -> Orders.a"),
        # An event and a job are one circle.
        (job_of("a", "await self.placed(Placed(order))")
         + "\n    @listen\n    async def on(self, event: Placed) -> None:\n        await self.a.later(event.order)\n",
         "Orders.a"),
    ],
)
def test_jobs_that_may_start_each_other_are_a_warning(tmp_path, jobs, path):
    done = jobs_app(tmp_path, JOBS + jobs)
    only(done, "circle.jobs", "warning", path)
    assert found(done, "circle.events") == [], done.stdout


def test_a_later_step_of_a_saga_that_adds_the_job_that_starts_it_is_a_circle(tmp_path):
    source = JOBS + "    checkout: \"Checkout\"\n" + job_of("a", "pass")
    done = jobs_app(tmp_path, source + saga_of("await self.again.later(order)"))
    one = only(done, "circle.jobs", "warning", "Checkout.again")
    assert "Checkout.second may add Checkout.again" in one["text"], one


@pytest.mark.parametrize(
    "jobs",
    [
        # The next page: a job that adds itself is wanted.
        job_of("a", "await self.a.later(order + 1)"),
        job_of("a", "await self.a.batch([(order,)], then=self.a)"),
        # A chain that ends.
        job_of("a", "await self.b.later(order)") + job_of("b", "pass"),
        # `.start` of something that is no saga adds nothing.
        "    timer: \"Timer\"\n" + job_of("a", "await self.timer.start(order)")
        + "\n\n@service\nclass Timer:\n    async def start(self, order: int) -> None:\n        pass\n",
    ],
)
def test_jobs_without_a_provable_circle_are_not_told(tmp_path, jobs):
    done = jobs_app(tmp_path, JOBS + jobs)
    assert found(done, "circle.jobs") == [], done.stdout


def test_a_job_that_leads_into_a_circle_is_not_part_of_it(tmp_path):
    jobs = job_of("a", "await self.b.later(order)") + job_of("b", "await self.c.later(order)")
    done = jobs_app(tmp_path, JOBS + jobs + job_of("c", "await self.b.later(order)"))
    one = only(done, "circle.jobs", "warning", "Orders.b -> Orders.c -> Orders.b")
    assert "Orders.a ->" not in one["text"], one["text"]


PERSONAL = """from typing import Annotated

from vector2.db import Model, NotPersonal, Person, Personal, key


class Visit(Model):
    id: int = key()
    email: str
    tenant_id: str
    ip_address: Annotated[str, NotPersonal()] = ""
    page: str = ""


class Order(Model):
    id: int = key()
    user_id: Annotated[str, Person(erase="delete")]
    email: str = ""


class Note(Model):
    id: int = key()
    user_id: Annotated[str | None, Person(erase="blank")]
    email: str | None = None
    phone: Annotated[str | None, Personal()] = None
"""


@pytest.mark.parametrize("uses, told", [('["postgres", "jobs", "userdata"]', 2), ('["postgres"]', 0)])
def test_check_names_the_personal_fields_without_a_mark(tmp_path, uses, told):
    if not os.environ.get("VECTOR2_TEST_EVENTS"):
        pytest.skip("VECTOR2_TEST_EVENTS is not set")
    database = os.environ.get("VECTOR2_TEST_DB_CONFIG", "")
    toml = TOML + f"[modules]\nuse = {uses}\n[db]\n{database}\n"
    files = {"features/orders/unit.py": unit("orders", "from . import people\n"), "features/orders/people.py": PERSONAL}
    done = check(project(tmp_path, files, toml), "--json")
    warned = found(done, "personal.unmarked")
    # `Visit.email` and `Note.email`; a row that is deleted as a whole is covered.
    assert len(warned) == told, done.stdout
    assert all(one["level"] == "warning" and one["why"] and one["ideas"] for one in warned), warned
