"""A handler that never returns holds the event loop, which is what hears a stop. The
server ends all the same, and the log says before that which handler it is."""

import os
import signal
import subprocess
import sys
import threading
import time

import pytest

from conftest import Client, TCP
from test_services import free_port

APP = """from vector2 import App, query, unit


@unit(path="/w")
class Work:
    @query(path="/for-ever", public=True)
    def for_ever(self) -> int:
        while True:
            pass

    @query(path="/ok", public=True)
    def ok(self) -> int:
        return 1


app = App(Work)
if __name__ == "__main__":
    app.run()
"""


@pytest.mark.skipif(sys.platform != "linux", reason="several workers need Linux")
@pytest.mark.parametrize("workers", [1, 2])
def test_two_stops_end_a_server_that_hears_none(tmp_path, workers):
    port = free_port()
    (tmp_path / "app.py").write_text(APP, encoding="utf-8")
    (tmp_path / "vector.toml").write_text(f"{TCP}port = {port}\nworkers = {workers}\n", encoding="utf-8")
    log = tmp_path / "server.log"
    with log.open("w") as out:
        server = subprocess.Popen([sys.executable, "app.py"], cwd=tmp_path, stdout=out, stderr=out, start_new_session=True)
    try:
        client = Client(port)
        for _ in range(100):
            try:
                assert client.send("GET", "/w/ok").json == 1
                break
            except OSError:
                time.sleep(0.1)
        client.timeout = 30
        threading.Thread(target=lambda: pytest.raises(Exception, client.send, "GET", "/w/for-ever"), daemon=True).start()
        until = time.monotonic() + 15
        while "has held up all requests" not in log.read_text() and time.monotonic() < until:
            time.sleep(0.1)
        assert "Work.for_ever (" in log.read_text(), log.read_text()
        os.kill(server.pid, signal.SIGTERM)
        time.sleep(0.3)
        os.kill(server.pid, signal.SIGTERM)
        assert server.wait(timeout=12) == 1, log.read_text()
    finally:
        if server.poll() is None:
            os.killpg(server.pid, signal.SIGKILL)
