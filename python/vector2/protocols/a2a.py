"""A2A: agent card, tasks, streaming, a server and a client.

Spec: Agent2Agent (A2A) protocol, version 0.3.0 (JSON-RPC 2.0 over HTTPS). Target: 0.3.0.
Unsure: the spec moved names between drafts. The card path `/.well-known/agent-card.json`,
the methods `message/send`, `message/stream`, `tasks/get`, `tasks/cancel` and the part
kinds (`data`, `text`) are taken from 0.3.0 and must be checked against the spec before a release.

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
from vector2.protocols.remote import RemoteClient, RemoteError

SPEC = "0.3.0"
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
        if (type(message) is not dict or message.get("role") != "user" or type(message.get("parts")) is not list
                or len(message["parts"]) != 1 or type(message["parts"][0]) is not dict
                or message["parts"][0].get("kind") != "data" or type(message["parts"][0].get("data")) is not dict):
            raise PolicyDenied("E_VALIDATION", "Send one user message with one data part.")
        data = message["parts"][0]["data"]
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

    `version` is the protocol version the client speaks. "0.3" (the default) sends `message/send`
    with `role: user` and no version header. "1.0" sends the `A2A-Version: 1.0` header, `SendMessage`
    and `ROLE_USER`.
    """

    def __init__(self, endpoint: str, allowed_hosts: Sequence[str], *, token: str | None = None,
                 timeout: float = 10.0, transport=None, resolve=None, version: str = "0.3"):
        if version not in ("0.3", "1.0"):
            raise ValueError("A2A version must be 1.0 or 0.3")
        self._remote = RemoteClient(allowed_hosts, timeout=timeout, transport=transport, resolve=resolve)
        self._endpoint = endpoint
        self._token = token
        self._version = version

    def _headers(self) -> dict[str, str]:
        return {"a2a-version": "1.0"} if self._version == "1.0" else {}

    async def card(self, base_url: str) -> dict:
        body = await self._remote.get(base_url.rstrip("/") + CARD_PATH, token=self._token,
                                      headers=self._headers())
        return _json(body)

    async def send(self, operation: str, arguments: dict, *, context: str | None = None) -> dict:
        if type(operation) is not str or type(arguments) is not dict:
            raise RemoteError("Send an operation name and an arguments object.")
        data = {"operation": operation, "arguments": arguments}
        if self._version == "1.0":
            message = {"role": "ROLE_USER", "messageId": uuid.uuid4().hex, "parts": [{"data": data}]}
            method = "SendMessage"
        else:
            message = {"role": "user", "messageId": uuid.uuid4().hex, "kind": "message",
                       "parts": [{"kind": "data", "data": data}]}
            method = "message/send"
        if context is not None:
            message["contextId"] = context
        envelope = {"jsonrpc": "2.0", "id": uuid.uuid4().hex, "method": method,
                    "params": {"message": message}}
        reply = _json(await self._remote.post_json(self._endpoint, envelope, token=self._token,
                                                   headers=self._headers()))
        if "error" in reply:
            raise RemoteError("The A2A server refused the message.")
        result = reply.get("result", {})
        if self._version == "1.0" and type(result) is dict and type(result.get("task")) is dict:
            result = result["task"]  # SendMessage answers with a task or a message, wrapped by its kind
        return result


def _json(body: bytes):
    try:
        return json.loads(body)
    except (ValueError, RecursionError):
        raise RemoteError("The remote reply is not JSON.") from None
