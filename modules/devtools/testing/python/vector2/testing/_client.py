"""The client. It only declares and waits: matching a route, building its input
and every check are in Rust."""

import annotationlib
import base64
import contextlib
import dataclasses
import enum
import inspect
import json
import secrets
import sys
from collections.abc import Callable, Iterable, Mapping
from datetime import date, time, timedelta
from decimal import Decimal
from urllib.parse import urlencode
from uuid import UUID

from vector2 import _engine, _loop, errors
from vector2._engine import App, Caller, Secret, delta_text, set_items
from vector2.testing._clock import MovedClock
from vector2.testing._databases import Databases, marked, whole
from vector2.testing._jobs import JobFailed, JobRun
from vector2.testing._reply import Reply
from vector2.testing._sent import Sent
from vector2.testing._typed import returned

def caller(user: str = "", *, tenant: str = "test", allow: Iterable[str] = ()) -> Caller:
    """A caller made by hand. It may do what `allow` names, and nothing more: the
    roles of the app add no permission that is not listed, so list a role and
    the permissions that it should give. None, or no `caller=`, is anonymous."""
    return Caller(tenant, user, list(allow))


@dataclasses.dataclass(frozen=True, slots=True)
class Response:
    """An answer: its status and its body."""

    status: int
    body: bytes
    headers: tuple[tuple[str, str], ...] = ()
    """The headers of the answer of `get`, `post` and the like, names in lower case."""

    def header(self, name: str) -> list[str]:
        """Every value of one header, such as each `set-cookie`."""
        return [value for found, value in self.headers if found == name.lower()]

    @property
    def json(self):
        return json.loads(self.body) if self.body else None

    @property
    def error(self) -> str:
        """The error code of a refusal, such as E_FORBIDDEN. Empty for an answer."""
        return _refusal(self)[0] if self.status >= 400 else ""


def _refusal(response: Response) -> tuple[str, str]:
    """`(code, message)` in either error form of an app."""
    try:
        body = response.json
        found = body.get("error", body)
        return str(found.get("code", "")), str(found.get("message") or found.get("detail") or "")
    except (ValueError, AttributeError):
        return "", response.body.decode(errors="replace")


def _raise(response: Response):
    code, message = _refusal(response)
    kinds = errors.VectorError.__subclasses__()
    kind = next((one for one in kinds if one.code == code), errors.VectorError)
    error = kind(message or f"status {response.status}")
    error.status = response.status
    raise error


def _plain(value):
    """The values that JSON has no form for, as the app's parameters read them."""
    if isinstance(value, Secret):
        return value.reveal()
    if isinstance(value, enum.Enum):
        return value.value
    if isinstance(value, (date, time)):
        return value.isoformat()
    if isinstance(value, timedelta):
        return delta_text(value)
    if isinstance(value, (set, frozenset)):
        return set_items(value)
    if isinstance(value, (UUID, Decimal)):
        return str(value)
    if isinstance(value, bytes):
        return base64.urlsafe_b64encode(value).decode()
    if dataclasses.is_dataclass(value) and not isinstance(value, type):
        return {field.name: getattr(value, field.name) for field in dataclasses.fields(value) if field.init}
    raise TypeError(f"a test cannot send a {type(value).__name__}; pass plain values or a dataclass")


def _form(fields: dict, files: dict) -> tuple[str, bytes]:
    """The content type and body of a form, as a browser writes it."""
    pairs = [(name, one) for name, value in fields.items() for one in (value if isinstance(value, list) else [value])]
    if not files:
        return "application/x-www-form-urlencoded", urlencode(pairs).encode()
    boundary = secrets.token_hex(16)
    written = lambda text: text.replace('"', "%22").replace("\r", "%0D").replace("\n", "%0A")
    parts = [(name, None, str(value).encode()) for name, value in pairs]
    for name, value in files.items():
        parts += [(name, one[0], one[1]) for one in (value if isinstance(value, list) else [value])]
    body = b""
    for name, filename, data in parts:
        head = f'--{boundary}\r\nContent-Disposition: form-data; name="{written(name)}"'
        if filename is not None:
            head += f'; filename="{written(filename)}"'
        body += head.encode() + b"\r\n\r\n" + data + b"\r\n"
    return f"multipart/form-data; boundary={boundary}", body + f"--{boundary}--\r\n".encode()


def _json(value) -> bytes:
    return json.dumps(value, default=_plain, allow_nan=False, separators=(",", ":")).encode()


def _texts(values: Mapping | None) -> list:
    """`(name, text)` pairs, one for each value that would be sent."""
    pairs = []
    for name, value in (values or {}).items():
        for one in value if isinstance(value, (list, tuple, set, frozenset)) else (value,):
            one = _plain(one) if not isinstance(one, (str, int, float)) else one
            pairs.append((name, ("true" if one else "false") if isinstance(one, bool) else str(one)))
    return pairs


class Client:
    """Runs an app without a port for the block `async with`.

    `app` is the App, or a function that makes it. With `replace=[Fake]` it must
    be a function that passes it on: `def make(**more): return App(Orders, **more)`.
    With `fresh` (the default) the block starts with empty databases: every SQLite
    file of the app is removed and its tables are made again, `:memory:` is
    always new, and for each PostgreSQL database `NAME` a database `NAME_v2t_...`
    is made on the same server and dropped at the end. MySQL, MongoDB and Neo4j
    databases keep what is in them."""

    def __init__(self, app: App | Callable[..., App], *, replace: list | None = None, fresh: bool = True):
        if not isinstance(app, App):
            app = app() if replace is None else app(replace=replace)
        elif replace is not None:
            raise TypeError(
                "replace= needs a function that makes the app: def make(**more): return App(..., **more)"
            )
        self.app = app
        self._databases = Databases(app=self.app, fresh=fresh)
        self._serving = None
        self.sent = Sent()
        self.clock = MovedClock()
        # `vector2 eval` sets it: the real model is asked, and tools send for real.
        self._live = False

    async def __aenter__(self):
        # A broken rule of the flavor stops the start before anything changes.
        for warning in self.app._enforce():
            _loop.log.warning(warning)
        # From here on the modules keep what they would send. It stops with the
        # client, also when the start fails.
        _engine.test_run(not self._live)
        try:
            await self._databases.prepare(servers=not self._live)
            serving = _loop.serving(self.app, listen=False)
            with marked("open"):
                await serving.__aenter__()
        except BaseException:
            try:
                await self._end()
            except Exception:
                # The reason of the failed start matters more.
                _loop.log.exception("the test database could not be dropped")
            raise
        self._serving = serving
        try:
            await self.sent._start()
        except BaseException:
            await self.__aexit__(*sys.exc_info())
            raise
        return self

    async def __aexit__(self, *error):
        serving, self._serving = self._serving, None
        try:
            return await serving.__aexit__(*error)
        finally:
            await self._end()

    async def _end(self):
        """Drops what was made and ends the test, also when it was cancelled."""
        try:
            await whole(self._databases.drop())
        finally:
            _engine.test_run(False)

    async def answer(self, method: str, url: str, reply: Reply):
        """What the call `method url` of `vector2.http` gets in this test. `url`
        is the whole address. A later answer for the same call replaces it."""
        body = reply.body
        if body is None:
            body = b"" if reply.json is None else _json(reply.json)
        values = (method.upper(), url, reply.status, body)
        await _engine.module_ask("testing.answer/1", values, None, "")

    async def run_jobs(self) -> list[JobRun]:
        """Runs the jobs that are due now, one after the other, also those that
        they put in. `JobFailed` when one does not end well."""
        found = json.loads(await _engine.module_ask("testing.run_jobs/1", (), None, ""))
        runs = [JobRun(*one) for one in found]
        if any(one.outcome != "done" for one in runs):
            raise JobFailed(runs)
        return runs

    async def _send(self, service: str, values: tuple, caller: Caller | None, *more) -> Response:
        if self._serving is None:
            raise RuntimeError("use the client inside `async with Client(app) as client:`")
        asker = None
        if caller is not None:
            # The handle that the engine gives to a module for a verified caller.
            asker = _engine.remote_asker(caller.tenant, caller.user_id, list(caller.permissions), -1.0, 0)
        try:
            status, body, *headers = await _engine.module_ask(service, (*values, asker, *more), None, "")
        finally:
            if asker is not None:
                _engine.remote_asker_end(asker)
        return Response(status, bytes(body), tuple((name, value) for name, value in (headers[0] if headers else ())))

    async def call(self, method: Callable, /, *args, caller: Caller | None = None, **kwargs):
        """Calls the route of `Unit.method` with the values its parameters take.
        Gives the answer as the method says it returns it: its dataclasses, dates
        and so on. A refusal is raised as its error class of `vector2.errors`."""
        function = getattr(method, "__func__", method)
        name = ".".join(function.__qualname__.split(".")[-2:])
        signature = inspect.signature(function, annotation_format=annotationlib.Format.STRING)
        names = list(signature.parameters)[1:]
        values = (name, names, _json(args), _json(kwargs))
        response = await self._send("testing.call/1", values, caller)
        if response.status >= 400:
            _raise(response)
        return returned(function, response.json)

    async def request(
        self, method: str, path: str, *, json=None, form=None, files=None, content: bytes | None = None,
        content_type: str = "application/octet-stream", caller: Caller | None = None,
        headers: Mapping | None = None, cookies: Mapping | None = None,
    ) -> Response:
        """One route by method and path, with its query. A refusal is a Response.

        `form` is name -> text or list of texts; `files` is name -> (file name,
        bytes) or a list of them, and makes the form multipart. `headers` and
        `cookies` are those that the route declares with `Header()` and
        `Cookie()`; a list sends a header once for each item. A `@raw` route takes
        `content` of the type `content_type`, and any header."""
        sent = None
        if headers or cookies:
            sent = _json({"headers": _texts(headers), "cookies": _texts(cookies)})
        if content is not None:
            if json is not None or form is not None or files is not None:
                raise TypeError("a request has content=, json= or a form, only one of them")
            values = (method, path, bytes(content), sent)
            return await self._send("testing.request/1", values, caller, content_type)
        if form is None and files is None:
            values = (method, path, None if json is None else _json(json), sent)
            return await self._send("testing.request/1", values, caller, None)
        if json is not None:
            raise TypeError("a request has json= or a form, not both")
        kind, body = _form(form or {}, files or {})
        return await self._send("testing.request/1", (method, path, body, sent), caller, kind)

    async def get(
        self, path: str, *, caller: Caller | None = None, headers: Mapping | None = None,
        cookies: Mapping | None = None,
    ) -> Response:
        return await self.request("GET", path, caller=caller, headers=headers, cookies=cookies)

    async def post(
        self, path: str, *, json=None, form=None, files=None, content: bytes | None = None,
        content_type: str = "application/octet-stream", caller: Caller | None = None,
        headers: Mapping | None = None, cookies: Mapping | None = None,
    ) -> Response:
        return await self.request(
            "POST", path, json=json, form=form, files=files, content=content,
            content_type=content_type, caller=caller, headers=headers, cookies=cookies
        )

    async def put(
        self, path: str, *, json=None, form=None, files=None, content: bytes | None = None,
        content_type: str = "application/octet-stream", caller: Caller | None = None,
        headers: Mapping | None = None, cookies: Mapping | None = None,
    ) -> Response:
        return await self.request(
            "PUT", path, json=json, form=form, files=files, content=content,
            content_type=content_type, caller=caller, headers=headers, cookies=cookies
        )

    async def patch(
        self, path: str, *, json=None, form=None, files=None, content: bytes | None = None,
        content_type: str = "application/octet-stream", caller: Caller | None = None,
        headers: Mapping | None = None, cookies: Mapping | None = None,
    ) -> Response:
        return await self.request(
            "PATCH", path, json=json, form=form, files=files, content=content,
            content_type=content_type, caller=caller, headers=headers, cookies=cookies
        )

    async def delete(
        self, path: str, *, caller: Caller | None = None, headers: Mapping | None = None,
        cookies: Mapping | None = None,
    ) -> Response:
        return await self.request("DELETE", path, caller=caller, headers=headers, cookies=cookies)
