"""A2A: agent card, tasks, streaming, a server and a client.

Spec: Agent2Agent (A2A) protocol, versions 0.3.0 and 1.0 (JSON-RPC 2.0 over HTTPS). The client
speaks both; the wire shapes are checked against the official `a2a-sdk` models in tests/proof.
The server speaks 0.3.0 only: the methods `message/send`, `message/stream`, `tasks/get`, `tasks/cancel`.

Server: the card lists the operations exposed to `a2a`. A message holds exactly one
`data` part `{"operation": name, "arguments": {...}}`, run through the shared `Policy`.
Tasks are kept per tenant and user, in a bounded store. Streaming returns the state
changes (working, artifact, completed) in one bounded reply. It is not incremental yet.

Client: HTTPS only, allowlisted hosts, see `remote.py`. The client never follows redirects.
"""

import json
import uuid
from collections.abc import AsyncIterator, Sequence

from vector2.core.unit import Caller
from vector2.protocols.jsonrpc import Rpc
from vector2.protocols.policy import Policy, PolicyDenied
from vector2.protocols.remote import MAX_TEXT, RemoteClient, RemoteError

SPEC = "0.3.0"
COMPLETED = frozenset({"completed", "TASK_STATE_COMPLETED"})
CARD_PATH = "/.well-known/agent-card.json"
MAX_TASKS = 256
_TERMINAL = frozenset({"completed", "failed", "canceled"})


def card(policy: Policy, *, name: str, description: str, url: str, skills: Sequence[str] = (),
         version: str = "0.1.0") -> dict:
    """The public agent card. It lists only the operations named in `skills` (exposed to `a2a`).

    Permissions are never shown. The card is a list of names only; every call is still checked by `Policy`.
    """
    if len(skills) > 64:
        raise ValueError("Advertise at most 64 skills")
    listed = []
    for skill in skills:
        described = policy.describe(skill, "a2a")
        if described is None:
            raise ValueError(f"Skill {skill!r} is not exposed to a2a")
        listed.append({"id": described["name"], "name": described["name"],
                       "description": described["description"], "tags": ["vector2"]})
    return {
        "name": name, "description": description, "url": url, "version": version,
        "protocolVersion": SPEC,
        "capabilities": {"streaming": True, "pushNotifications": False},
        "defaultInputModes": ["application/json"], "defaultOutputModes": ["application/json"],
        "skills": listed,
    }


class A2AServer:
    """Answer message/send, message/stream, tasks/get and tasks/cancel for verified callers."""

    def __init__(self, policy: Policy, *, name: str, description: str, url: str, skills: Sequence[str] = (),
                 max_tasks: int = MAX_TASKS):
        if not 0 < max_tasks <= MAX_TASKS:
            raise ValueError("Keep at most 256 stored tasks")
        card(policy, name=name, description=description, url=url, skills=skills)  # validates skills now
        self._policy = policy
        self._name, self._description, self._url = name, description, url
        self._skills = tuple(skills)
        self._max = max_tasks
        self._tasks: dict[tuple[str, str, str], dict] = {}
        self._rpc = Rpc({
            "message/send": self._send,
            "tasks/get": self._get,
            "tasks/cancel": self._cancel,
        })

    def card(self) -> dict:
        return card(self._policy, name=self._name, description=self._description, url=self._url,
                    skills=self._skills)

    async def handle(self, body: bytes, caller: Caller) -> bytes | None:
        """One JSON-RPC request. `message/stream` is served by `stream`."""
        return await self._rpc.handle(body, caller)

    async def stream(self, body: bytes, caller: Caller) -> list[dict]:
        """The events of message/stream as one list. The HTTP layer streams them with `stream_events`."""
        return [item async for item in self.stream_events(body, caller)]

    async def stream_events(self, body: bytes, caller: Caller) -> AsyncIterator[dict]:
        """The events of message/stream, one at a time: `working` at once, then the artifact
        and the final status when the operation ends. A refused request raises PolicyDenied
        on the first event, before any event is yielded."""
        try:
            request = json.loads(body)
        except (ValueError, RecursionError):
            raise PolicyDenied("E_VALIDATION", "The body is not valid JSON.") from None
        if type(request) is not dict or request.get("method") != "message/stream":
            raise PolicyDenied("E_VALIDATION", "Send a message/stream request.")
        task, data = self._begin(request.get("params", {}), caller)
        base = {"taskId": task["id"], "contextId": task["contextId"]}
        yield {"kind": "status-update", **base, "status": {"state": "working"}, "final": False}
        await self._finish(task, data, caller)
        if task["artifacts"]:
            yield {"kind": "artifact-update", **base, "artifact": task["artifacts"][0], "lastChunk": True}
        yield {"kind": "status-update", **base, "status": task["status"], "final": True}

    async def _send(self, params, caller):
        return await self._run(params, caller)

    async def _run(self, params, caller) -> dict:
        task, data = self._begin(params, caller)
        await self._finish(task, data, caller)
        return _view(task)

    def _begin(self, params, caller) -> tuple[dict, dict]:
        """Checks the message and stores a new working task. Returns the task and the operation's data."""
        message = params.get("message") if type(params) is dict else None
        parts = message.get("parts") if type(message) is dict else None
        if (type(message) is not dict or message.get("role") != "user" or type(parts) is not list
                or not 1 <= len(parts) <= 8 or not all(type(p) is dict and p.get("kind") in ("text", "data") for p in parts)
                or sum(p.get("kind") == "data" for p in parts) != 1):
            raise PolicyDenied("E_VALIDATION", "Send one user message with one data part (text parts are optional).")
        data = next(p["data"] for p in parts if p.get("kind") == "data")
        if type(data) is not dict:
            raise PolicyDenied("E_VALIDATION", "Send one user message with one data part (text parts are optional).")
        context = message.get("contextId") or uuid.uuid4().hex
        task_id = uuid.uuid4().hex
        key = (caller.tenant, caller.user_id, task_id)
        self._make_room()
        task = {"id": task_id, "contextId": str(context)[:128], "kind": "task",
                "status": {"state": "working"}, "artifacts": []}
        self._tasks[key] = task
        return task, data

    async def _finish(self, task: dict, data: dict, caller: Caller) -> None:
        """Runs the operation and sets the task's result or failure."""
        try:
            result = await self._policy.invoke("a2a", data.get("operation"), data.get("arguments", {}), caller)
            task["artifacts"] = [{"artifactId": uuid.uuid4().hex,
                                  "parts": [{"kind": "data", "data": result}]}]
            task["status"] = {"state": "completed"}
        except PolicyDenied as denied:
            # A refused operation is a failed task, not a transport error.
            # A2A 0.3.0 requires messageId on every Message, including the failure message.
            task["status"] = {"state": "failed", "message": {"kind": "message", "role": "agent",
                                                              "messageId": uuid.uuid4().hex,
                                                              "parts": [{"kind": "text",
                                                                         "text": denied.message}]}}

    def _make_room(self):
        if len(self._tasks) < self._max:
            return
        finished = [key for key, value in self._tasks.items() if value["status"]["state"] in _TERMINAL]
        if not finished:
            raise PolicyDenied("E_OVERLOAD", "Wait for a running task to finish.")
        del self._tasks[finished[0]]

    def _find(self, caller, params):
        task_id = params.get("id") if type(params) is dict else None
        if type(task_id) is not str:
            raise PolicyDenied("E_VALIDATION", "Send the task id.")
        task = self._tasks.get((caller.tenant, caller.user_id, task_id))
        if task is None:
            raise PolicyDenied("E_NOT_FOUND", "No such task for this caller.")
        return task

    async def _get(self, params, caller):
        return _view(self._find(caller, params))

    async def _cancel(self, params, caller):
        task = self._find(caller, params)
        if task["status"]["state"] in _TERMINAL:
            raise PolicyDenied("E_VALIDATION", "A finished task cannot be canceled.")
        task["status"] = {"state": "canceled"}
        return _view(task)


def _view(task: dict) -> dict:
    return dict(task)


class A2AClient:
    """Fetch an agent card and send messages to an allowlisted HTTPS A2A server.

    `version` is "auto" (the default), "1.0" or "0.3". On "auto" the version comes from the agent card
    (`adopt`): 1.0 lists `protocolVersion` on each `supportedInterfaces` entry, 0.3 has a top-level
    `protocolVersion`. An explicit version overrides the card. Each message carries a plain text part
    (what a text-only agent reads) and one data part `{operation, arguments}` (what our own agents read).
    """

    def __init__(self, endpoint: str, allowed_hosts: Sequence[str], *, token: str | None = None,
                 timeout: float = 10.0, transport=None, resolve=None, version: str = "auto",
                 allow_private: bool = False):
        if version not in ("auto", "0.3", "1.0"):
            raise ValueError("A2A version must be auto, 1.0 or 0.3")
        self._remote = RemoteClient(allowed_hosts, timeout=timeout, transport=transport, resolve=resolve,
                                    allow_private=allow_private)
        self._endpoint = endpoint
        self._token = token
        self._pinned = None if version == "auto" else version
        self._version = self._pinned

    @property
    def version(self) -> str | None:
        """The version in use, or None until the card was read on "auto"."""
        return self._version

    def _headers(self) -> dict[str, str]:
        return {"a2a-version": "1.0"} if self._version == "1.0" else {}

    def adopt(self, card: dict) -> str:
        """Choose the version from the agent card unless a version was set. Raises if the card does not say."""
        found = None
        interfaces = card.get("supportedInterfaces")
        if type(interfaces) is list:
            for item in interfaces[:16]:
                if (type(item) is dict and item.get("protocolBinding") == "JSONRPC"
                        and str(item.get("protocolVersion", "")).startswith("1.")):
                    found = "1.0"
        if found is None and str(card.get("protocolVersion", "")).startswith("0.3"):
            found = "0.3"
        if self._pinned is None:
            if found is None:
                raise RemoteError("The agent card does not say which A2A version it speaks; set version.")
            self._version = found
        return self._version

    async def card(self, base_url: str) -> dict:
        body = await self._remote.get(base_url.rstrip("/") + CARD_PATH, token=self._token,
                                      headers=self._headers())
        return _json(body)

    async def send(self, operation: str, arguments: dict, *, context: str | None = None) -> dict:
        """Send one message. Returns {"state", "text", "data"} from the task or the direct message."""
        if type(operation) is not str or type(arguments) is not dict or self._version is None:
            raise RemoteError("Send an operation name and an arguments object; read the agent card first.")
        data = {"operation": operation, "arguments": arguments}
        plain = json.dumps(data, ensure_ascii=False, allow_nan=False)
        if self._version == "1.0":
            parts = [{"text": plain}, {"data": data}]
            message = {"role": "ROLE_USER", "messageId": uuid.uuid4().hex, "parts": parts}
            method = "SendMessage"
        else:
            parts = [{"kind": "text", "text": plain}, {"kind": "data", "data": data}]
            message = {"role": "user", "messageId": uuid.uuid4().hex, "kind": "message", "parts": parts}
            method = "message/send"
        if context is not None:
            message["contextId"] = context
        envelope = {"jsonrpc": "2.0", "id": uuid.uuid4().hex, "method": method,
                    "params": {"message": message}}
        reply = _json(await self._remote.post_json(self._endpoint, envelope, token=self._token,
                                                   headers=self._headers()))
        if type(reply) is not dict or "error" in reply:
            raise RemoteError("The A2A server refused the message.")
        return answer_of(reply.get("result"))


def answer_of(result: object) -> dict:
    """The normalized answer of a task or a direct message, in 0.3 or 1.0 shape. Not completed is an error."""
    if type(result) is not dict:
        raise RemoteError("The A2A reply has no result.")
    if type(result.get("task")) is dict:  # 1.0 SendMessage answers {"task": ...} or {"message": ...}
        result = result["task"]
    elif type(result.get("message")) is dict:
        return {"state": "completed", **_parts(result["message"].get("parts"))}
    elif result.get("kind") == "message":  # 0.3 direct message
        return {"state": "completed", **_parts(result.get("parts"))}
    status = result.get("status")
    if type(status) is not dict or status.get("state") not in COMPLETED:
        raise RemoteError("The A2A task did not complete.")
    artifacts = result.get("artifacts") or []
    if type(artifacts) is not list or len(artifacts) > 16:
        raise RemoteError("Too many artifacts.")
    parts = []
    for artifact in artifacts:
        if type(artifact) is not dict:
            raise RemoteError("A bad artifact.")
        parts.extend(artifact.get("parts") or [])
    return {"state": "completed", **_parts(parts)}


def _parts(parts: object) -> dict:
    """The first data part and the joined text parts. Other parts (files, extra data) are ignored."""
    if parts is None:
        parts = []
    if type(parts) is not list or len(parts) > 32:
        raise RemoteError("Too many message parts.")
    texts, data = [], []
    for part in parts:
        if type(part) is not dict:
            raise RemoteError("A bad message part.")
        if "text" in part:
            if type(part["text"]) is not str:
                raise RemoteError("A bad text part.")
            texts.append(part["text"])
        elif "data" in part:
            data.append(part["data"])
    text = "\n".join(texts) if texts else None
    if text is not None and len(text) > MAX_TEXT:
        raise RemoteError("The text answer is too long.")
    return {"text": text, "data": data[0] if data else None}


def _json(body: bytes):
    try:
        return json.loads(body)
    except (ValueError, RecursionError):
        raise RemoteError("The remote reply is not JSON.") from None
