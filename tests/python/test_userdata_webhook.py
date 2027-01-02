"""The way "webhook" of `notify` and the erase of a person, over a real app on
SQLite: the stored event of a notice names its user, is shown in the export and
goes with the erase; the events of others and of another tenant stay.

VECTOR2_TEST_NOTIFY=1 says that the modules are installed (tests/fixtures.sh)."""

import asyncio
import base64
import importlib.util
import os
import subprocess
import sys
import uuid

from vector2 import Caller, _loop, command, unit

from test_userdata_notify_mail import Me, _databases, _Job, _rows
from vector2.notify import Notifier


@unit(path="/")
class Shop:
    notifier: Notifier

    @command(path="/tell/{tenant}/{user}", public=True)
    async def tell(self, tenant: str, user: str) -> str:
        return (await self.notifier.send(user, "order", f"title-{user}", f"words-for-{user}", tenant=tenant)).state


async def test_the_event_of_a_notice_is_erased_with_its_person(serving, tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    monkeypatch.setattr(_loop, "on_open", [*_loop.on_open, _databases])
    file = str(tmp_path / "hook_test.db")
    config = (f'[server]\nhttp_tcp = true\n[db]\nkind = "sqlite"\nname = "{file}"\n'
              f'[modules]\nuse = ["db", "sqlite", "jobs", "webhooks", "notify", "userdata"]\n'
              f'[jobs]\npoll = "100ms"\n[notify]\nways = ["webhook"]\n')
    (tmp_path / "vector.toml").write_text(config, encoding="utf-8")
    key = base64.b64encode(os.urandom(32)).decode()
    for words in (["init"], ["set", "webhooks.data"]):
        done = subprocess.run([sys.executable, "-m", "vector2", "secrets", *words, "--flavor", "dev"],
                              input=key, text=True, capture_output=True)
        assert done.returncode == 0, done.stderr

    # The vault is read beside the file that makes the app.
    (tmp_path / "make_app.py").write_text("from vector2 import App\n\n\ndef make(*units, **options):\n"
                                          "    return App(*units, **options)\n", encoding="utf-8")
    spec = importlib.util.spec_from_file_location("make_app", tmp_path / "make_app.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)

    def app():
        return module.make(Shop, Me, tokens={"ana": Caller("one", "ana", ("userdata:others",))})

    job = _Job()
    await _loop._command(app(), job, str(tmp_path), "dev")
    assert job.answers[0][0] == 0, job.answers
    # Paused, so that each delivery waits. Without an endpoint no event is stored.
    for tenant in ("one", "two"):
        _rows(file, "insert into v2_hook_endpoints (id, tenant, url, types, secret, active, failures, paused_until, "
                    "last_error) values (?, ?, 'https://hooks.example/', '', 'x', 1, 0, "
                    "'2999-01-01T00:00:00.000000Z', '')", str(uuid.uuid4()), tenant)
    async with serving(app()) as (client, _):
        headers = client.bearer("ana")
        for tenant, user in [("one", "cat"), ("one", "dog"), ("two", "cat")]:
            reply = await client.call("POST", f"/tell/{tenant}/{user}")
            assert reply.json == "sent", reply.text
        stored = "select tenant, person from v2_hook_events order by tenant, person"
        assert _rows(file, stored) == [("one", "cat"), ("one", "dog"), ("two", "cat")]
        exported = "\n".join((await client.call("GET", "/person/export/cat", headers=headers)).json)
        assert exported.count("webhook events") == 1 and "words-for-dog" not in exported, exported

        started = await client.call("POST", "/person/erase/cat", headers=headers)
        assert started.status == 200, started.text
        for _ in range(100):
            state = (await client.call("GET", f"/person/status/{started.json}", headers=headers)).json
            if state == "done":
                break
            await asyncio.sleep(0.1)
        assert state == "done", state
        assert _rows(file, stored) == [("one", "dog"), ("two", "cat")]
        assert _rows(file, "select count(*) from v2_hook_events where body like '%cat%' and tenant = 'one'") == [(0,)]
