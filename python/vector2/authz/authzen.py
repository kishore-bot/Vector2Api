"""AuthZEN policy decisions through the Access Evaluation API.

Spec: OpenID AuthZEN Authorization API, Access Evaluation request:
POST {endpoint}/access/v1/evaluation with a JSON body of subject, action,
resource and context, and a JSON answer {"decision": true | false}.
The spec version was NOT verified in the session that wrote this code. Check
the published text before release.

Fail closed. A timeout, a network error, a non-200 answer, a non-boolean
decision, an invalid input, or a missing user all deny. Only real answers from
the policy point are cached, for at most `ttl` seconds.

`permit` checks the caller's local permission first, so the policy point is
asked only about callers who already hold the permission.
"""

import json
import time
from collections import OrderedDict
from collections.abc import Callable, Iterable, Mapping
from urllib.parse import urlsplit

from vector2.core.errors import Forbidden, StartupError
from vector2.web.client import Client

PATH = "/access/v1/evaluation"
MAX_TTL = 60.0
MAX_ANSWER_BYTES = 65536
_LIMIT = 256


class PolicyClient:
    """Asks one allowlisted https policy point whether a subject may act on a resource."""

    def __init__(self, endpoint: str, *, allowlist: Iterable[str], client: Client | None = None,
                 ttl: float = 5.0, cache_size: int = 1024, timeout: float = 2.0,
                 allow_private: bool = False, clock: Callable[[], float] = time.monotonic):
        parts = urlsplit(endpoint)
        host = (parts.hostname or "").lower()
        if parts.scheme != "https" or not host or parts.query or parts.fragment or parts.username or parts.password:
            raise StartupError("Use an https AuthZEN endpoint without credentials, query or fragment.")
        allowed = {name.lower() for name in allowlist}
        if host not in allowed:
            raise StartupError("Add the AuthZEN host to the allowlist before calling it.")
        if not 0 <= ttl <= MAX_TTL:
            raise StartupError("Set the AuthZEN decision cache TTL from 0 to 60 seconds.")
        if not 1 <= cache_size <= 65536:
            raise StartupError("Set the AuthZEN decision cache size from 1 to 65536 entries.")
        self._url = endpoint.rstrip("/") + PATH
        # No redirects: a redirect could leave the allowlisted host.
        self._client = client or Client(timeout=timeout, retries=0, max_redirects=0,
                                        max_response=MAX_ANSWER_BYTES, allow_private=allow_private)
        self._ttl = ttl
        self._size = cache_size
        self._clock = clock
        self._cache: OrderedDict[tuple, tuple[float, bool]] = OrderedDict()

    def clear_cache(self) -> None:
        """Forget every cached decision, for example after a policy change."""
        self._cache.clear()

    async def decide(self, *, subject_type: str, subject_id: str, action: str,
                     resource_type: str, resource_id: str, context: Mapping[str, str] | None = None) -> bool:
        """True only when the policy point answers true. Every failure answers False."""
        fields = (subject_type, subject_id, action, resource_type, resource_id)
        if not all(isinstance(item, str) and 0 < len(item) <= _LIMIT for item in fields):
            return False
        extra = dict(context or {})
        if not all(isinstance(key, str) and isinstance(value, str) and len(value) <= _LIMIT
                   for key, value in extra.items()):
            return False
        key = (*fields, tuple(sorted(extra.items())))
        now = self._clock()
        cached = self._cache.get(key)
        if cached is not None:
            if cached[0] > now:
                self._cache.move_to_end(key)
                return cached[1]
            del self._cache[key]
        body = {
            "subject": {"type": subject_type, "id": subject_id},
            "action": {"name": action},
            "resource": {"type": resource_type, "id": resource_id},
            "context": extra,
        }
        try:
            reply = await self._client.request(
                "POST", self._url, headers={"content-type": "application/json", "accept": "application/json"},
                body=json.dumps(body, separators=(",", ":"), allow_nan=False).encode("utf-8"))
            if reply.status != 200:
                return False
            answer = json.loads(reply.body)
        except Exception:  # Fail closed on anything: timeout, network, bad JSON, bad input.
            return False
        decision = answer.get("decision") if isinstance(answer, dict) else None
        if type(decision) is not bool:
            return False
        if self._ttl > 0:
            self._store(key, now + self._ttl, decision)
        return decision

    def _store(self, key: tuple, expires: float, decision: bool) -> None:
        self._cache[key] = (expires, decision)
        self._cache.move_to_end(key)
        while len(self._cache) > self._size:
            self._cache.popitem(last=False)

    async def permit(self, caller, permission: str, *, resource_type: str, resource_id: str,
                     action: str | None = None) -> bool:
        """The caller's local permission and the policy decision must both allow it."""
        if caller is None or permission not in getattr(caller, "permissions", ()):
            return False
        if not getattr(caller, "user_id", ""):
            return False
        return await self.decide(subject_type="user", subject_id=caller.user_id, action=action or permission,
                                 resource_type=resource_type, resource_id=resource_id,
                                 context={"tenant": caller.tenant})

    async def require(self, caller, permission: str, *, resource_type: str, resource_id: str,
                      action: str | None = None) -> None:
        """Raise Forbidden unless `permit` allows the action."""
        if not await self.permit(caller, permission, resource_type=resource_type,
                                 resource_id=resource_id, action=action):
            raise Forbidden("The policy decision point did not allow this action.")
