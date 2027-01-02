"""What a test sees of mails, calls and jobs, and that nothing leaves the computer.
Needs the modules `testing`, `sqlite`, `mail`, `http` and `jobs` installed."""

import asyncio
import contextlib
import importlib.util
import pathlib
import socket
import sys

import pytest

from vector2 import errors
from vector2.mail import Mailer, Message
from vector2.testing import Blocking, Client, JobFailed, Reply

SETTINGS = """[modules]
use = ["db", "sqlite", "testing", "mail", "http", "jobs"]
[db]
kind = "sqlite"
name = "app_test.db"
[mail]
host = "127.0.0.1"
port = {port}
tls = "none"
sender = "shop@example.com"
[http.rates]
base = "https://api.example.invalid/v1"
"""


def loaded(folder, port: int):
    (folder / "vector.toml").write_text(SETTINGS.format(port=port), encoding="utf-8")
    source = pathlib.Path(__file__).with_name("sent_app.py").read_text(encoding="utf-8")
    (folder / "shop_app.py").write_text(source, encoding="utf-8")
    spec = importlib.util.spec_from_file_location(f"shop_app_{folder.name}", folder / "shop_app.py")
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


@pytest.fixture
def relay():
    """A mail relay that nobody should reach."""
    listener = socket.socket()
    listener.bind(("127.0.0.1", 0))
    listener.listen()
    listener.setblocking(False)
    yield listener
    listener.close()


def reached(listener) -> bool:
    try:
        listener.accept()[0].close()
    except BlockingIOError:
        return False
    return True


def run(coroutine):
    return asyncio.run(coroutine, loop_factory=asyncio.SelectorEventLoop)


def test_every_mail_is_kept_and_none_goes_out(tmp_path, relay):
    app = loaded(tmp_path, relay.getsockname()[1])

    async def main():
        async with Client(app.make) as client:
            first = await client.call(app.Shop.greet, "ann@example.com")
            await client.call(app.Shop.own, "bo@example.com")
            mails = await client.sent.mails()
            assert [one.to for one in mails] == [("ann@example.com",), ("bo@example.com",)]
            assert mails[0].id == first and mails[0].sender == "shop@example.com"
            assert mails[1].attachments[0].data == b"abc"
            with pytest.raises(errors.Invalid):
                await client.call(app.Shop.greet, "not an address")
            assert len(await client.sent.mails()) == 2
        async with Client(app.make) as client:
            assert await client.sent.mails() == []

    run(main())
    assert not reached(relay)


def test_a_call_gets_the_answer_of_the_test_or_says_what_to_write(tmp_path, relay):
    app = loaded(tmp_path, relay.getsockname()[1])
    url = "https://api.example.invalid/v1/latest"

    async def main():
        async with Client(app.make) as client:
            with pytest.raises(errors.Unavailable) as missing:
                await client.call(app.Shop.latest)
            await client.answer("get", url, Reply(json=app.Rate("eur", 7)))
            assert await client.call(app.Shop.latest) == 7
            orders = "https://api.example.invalid/v1/orders"
            await client.answer("POST", orders, Reply(status=409))
            assert await client.call(app.Shop.buy, app.Order("tea")) == 409
            calls = await client.sent.calls()
            assert [(one.method, one.url, one.status) for one in calls] == [
                ("GET", url, None), ("GET", url, 200), ("POST", orders, 409),
            ]
            assert calls[2].body == {"name": "tea", "copies": 1}
            return str(missing.value)

    said = run(main())
    assert f'client.answer("GET", "{url}"' in said, said


def test_jobs_wait_for_the_test_and_run_one_after_the_other(tmp_path, relay):
    app = loaded(tmp_path, relay.getsockname()[1])

    async def main():
        async with Client(app.make) as client:
            app.RAN.clear()
            await client.call(app.Shop.put, "now")
            await client.call(app.Shop.put_later)
            with pytest.raises(Exception):
                await client.call(app.Shop.undone)
            await asyncio.sleep(0.6)
            assert app.RAN == []
            jobs = await client.sent.jobs()
            assert [(one.name, one.state) for one in jobs] == [("Shop.pack", "ready"), ("Shop.pack", "waiting")]
            assert jobs[0].argument(app.Shop.pack, "order") == app.Order("now", 2)
            assert (jobs[1].due - jobs[0].due).total_seconds() > 100_000
            runs = await client.run_jobs()
            assert [(one.name, one.outcome) for one in runs] == [("Shop.pack", "done")]
            assert app.RAN == [app.Order("now", 2)]
            assert [one.subject for one in await client.sent.mails()] == ["now"]
            assert await client.run_jobs() == []
            # A job that a job puts in runs in the same call.
            await client.call(app.Shop.put_chain)
            assert [one.name for one in await client.run_jobs()] == ["Shop.first", "Shop.pack"]
            await client.call(app.Shop.put_broken)
            with pytest.raises(JobFailed, match="retry, ValueError") as failed:
                await client.run_jobs()
            assert failed.value.runs[0].outcome == "retry"

    run(main())
    assert not reached(relay)


def test_outside_a_test_mail_goes_out_and_the_services_are_closed(tmp_path, relay, monkeypatch):
    app = loaded(tmp_path, relay.getsockname()[1])
    from vector2 import _engine

    # The variable alone switches nothing: mail goes to the relay.

    async def main():
        # A client makes the tables; the server below is not in a test.
        async with Client(app.make):
            pass
        monkeypatch.setenv("V2_TESTING", "open")
        async with app.make().serve(port=0):
            message = Message(to=["ann@example.com"], subject="Hello", text="Hi")
            sending = asyncio.create_task(Mailer().send(message))
            for _ in range(100):
                if reached(relay):
                    break
                await asyncio.sleep(0.02)
            else:
                pytest.fail("the mail did not go to the relay")
            sending.cancel()
            with contextlib.suppress(BaseException):
                await sending
            _engine.module_call("mail.sent/1", (), None)

    with pytest.raises(RuntimeError, match="private"):
        run(main())


def test_a_test_that_is_not_async_reads_the_same(tmp_path, relay):
    app = loaded(tmp_path, relay.getsockname()[1])
    with Blocking(Client(app.make)) as client:
        client.call(app.Shop.put, "now")
        assert [one.name for one in client.jobs()] == ["Shop.pack"]
        client.run_jobs()
        assert [one.to for one in client.mails()] == [("pack@example.com",)]
        assert client.calls() == []
