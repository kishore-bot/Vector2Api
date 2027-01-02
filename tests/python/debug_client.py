"""A small client of the Debug Adapter Protocol, as VS Code is one."""

import contextlib
import json
import socket
import threading
from pathlib import Path


class Busy(Exception):
    """debugpy is still at the end of the session before: attach again."""


class Debugger:
    def __init__(self, port: int, seconds: float = 20, stubborn: bool = False) -> None:
        self.seconds = seconds
        self.stubborn = stubborn
        self.socket = socket.create_connection(("127.0.0.1", port), 10)
        self.socket.settimeout(None)
        self.file = self.socket.makefile("rb")
        self.number = 0
        self.events: list[dict] = []
        self.answers: dict[int, dict] = {}
        self.news = threading.Condition()
        self.ended = False
        threading.Thread(target=self._read, daemon=True).start()

    def _read(self) -> None:
        with contextlib.suppress(OSError, ValueError):
            while True:
                size = 0
                while line := self.file.readline().strip():
                    if line.lower().startswith(b"content-length"):
                        size = int(line.split(b":")[1])
                if not size:
                    break
                message = json.loads(self.file.read(size))
                with self.news:
                    if message["type"] == "response":
                        self.answers[message["request_seq"]] = message
                    else:
                        self.events.append(message)
                        if message["event"] == "terminated" and not self.stubborn:
                            # The app has ended: every client hangs up then.
                            break
                    self.news.notify_all()
        with self.news:
            self.ended = True
            self.news.notify_all()
        self.close()

    def send(self, command: str, **arguments) -> int:
        self.number += 1
        message = {"seq": self.number, "type": "request", "command": command, "arguments": arguments}
        body = json.dumps(message).encode()
        self.socket.sendall(b"Content-Length: %d\r\n\r\n" % len(body) + body)
        return self.number

    def answer(self, number: int) -> dict:
        with self.news:
            assert self.news.wait_for(lambda: number in self.answers, self.seconds), f"no answer: {self.events}"
            return self.answers[number]

    def ask(self, command: str, **arguments) -> dict:
        return self.answer(self.send(command, **arguments)).get("body", {})

    def event(self, name: str) -> dict:
        def first():
            return next((one for one in self.events if one["event"] == name), None)

        with self.news:
            assert self.news.wait_for(first, self.seconds), f"no {name}: {self.events}"
            found = first()
            self.events.remove(found)
            return found.get("body", {})

    def attach(self, file: Path, *lines: int) -> list[bool]:
        """Attaches with breakpoints on these lines. Gives which were taken."""
        self.ask("initialize", adapterID="debugpy", pathFormat="path", linesStartAt1=True, columnsStartAt1=True)
        attached = self.send("attach", justMyCode=True)
        with self.news:
            # A refusal comes in place of the event.
            self.news.wait_for(
                lambda: attached in self.answers or any(one["event"] == "initialized" for one in self.events),
                self.seconds)
            if attached in self.answers and "already being debugged" in self.answers[attached].get("message", ""):
                raise Busy
        self.event("initialized")
        points = [{"line": line} for line in lines]
        taken = self.ask("setBreakpoints", source={"path": str(file)}, breakpoints=points)["breakpoints"]
        self.ask("configurationDone")
        assert self.answer(attached)["success"]
        return [one["verified"] for one in taken]

    def stopped(self) -> tuple[int, str, dict[str, str]]:
        """Waits for a stop. Gives the thread, the function, and its variables."""
        thread = self.event("stopped")["threadId"]
        frame = self.ask("stackTrace", threadId=thread)["stackFrames"][0]
        scope = self.ask("scopes", frameId=frame["id"])["scopes"][0]
        values = self.ask("variables", variablesReference=scope["variablesReference"])["variables"]
        return thread, frame["name"], {one["name"]: one["value"] for one in values}

    def go_on(self, thread: int) -> None:
        self.ask("continue", threadId=thread)

    def until_end(self) -> bool:
        """Whether the app ended the connection."""
        with self.news:
            return self.news.wait_for(lambda: self.ended, self.seconds)

    def leave(self) -> None:
        """As "Disconnect" of an editor: the app goes on."""
        self.send("disconnect", terminateDebuggee=False)
        assert self.until_end()

    def close(self) -> None:
        with contextlib.suppress(OSError):
            self.socket.shutdown(socket.SHUT_RDWR)
        with contextlib.suppress(OSError):
            self.socket.close()
