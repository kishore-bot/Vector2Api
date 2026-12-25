"""Bounded OpenAPI contract tests against the disposable TestApp listener."""

import json
import math
import random
import re
from dataclasses import dataclass
from datetime import date, datetime
from urllib.parse import quote, urlencode
from uuid import UUID

from vector2.api.openapi import openapi
from vector2.core.errors import CliError
from vector2.testing import TestApp

_JSON = "application/json"
_PARAM = re.compile(r"\{([^{}]+)\}")
_TYPES = {
    "null": lambda v: v is None,
    "boolean": lambda v: type(v) is bool,
    "integer": lambda v: type(v) is int,
    "number": lambda v: type(v) in (int, float) and (type(v) is int or math.isfinite(v)),
    "string": lambda v: isinstance(v, str),
    "array": lambda v: isinstance(v, list),
    "object": lambda v: isinstance(v, dict),
}
_LIMIT = 512
_METHODS = {"get", "head", "delete", "post", "put", "patch", "query"}


class Unsupported(Exception):
    """An input schema cannot be sampled within the test budget."""


@dataclass(frozen=True, slots=True)
class Case:
    method: str
    template: str
    path: str
    body: bytes
    json_body: bool
    malformed: bool
    spec: dict


def _sample(schema: dict, rng: random.Random, budget: list[int], depth: int = 0):
    budget[0] -= 1
    if depth >= 12 or budget[0] < 0:
        raise Unsupported
    if options := schema.get("anyOf"):
        # Prefer a concrete value so that nullable fields exercise their actual type.
        options = [part for part in options if part.get("type") != "null"] or options
        return _sample(rng.choice(options), rng, budget, depth + 1)
    if choices := schema.get("enum"):
        return rng.choice(choices)
    match schema.get("type"):
        case "null":
            return None
        case "boolean":
            return rng.choice((True, False))
        case "integer" | "number":
            low, high = schema.get("minimum", -10), schema.get("maximum", 10)
            if low > high:
                # A one-sided bound can lie outside the small preferred range.
                high = max(low, high) if "maximum" not in schema else high
                low = min(low, high) if "minimum" not in schema else low
            if schema["type"] == "number":
                return rng.choice((low, high))
            low, high = math.ceil(low), math.floor(high)
            if low > high:
                raise Unsupported
            return rng.choice((low, high, rng.randint(low, high)))
        case "string":
            match schema.get("format"):
                case "date":
                    return "2030-01-01"
                case "date-time":
                    return "2030-01-01T00:00:00Z"
                case "uuid":
                    return f"00000000-0000-4000-8000-{rng.getrandbits(48):012x}"
            if schema.get("pattern"):
                return str(rng.randrange(100))
            low = schema.get("minLength", 0)
            high = min(schema.get("maxLength", max(low, 16)), 4_096)
            if low > high:
                raise Unsupported
            return "".join(rng.choices("abcdefghijklmnopqrstuvwxyz", k=rng.randint(max(low, min(high, 1)), high)))
        case "array":
            low, high = schema.get("minItems", 0), min(schema.get("maxItems", 3), 64)
            if low > high:
                raise Unsupported
            return [_sample(schema.get("items", {}), rng, budget, depth + 1)
                    for _ in range(rng.randint(low, high))]
        case "object":
            required = set(schema.get("required", ()))
            props = schema.get("properties", {})
            if len(required) > 64 or not required.issubset(props):
                raise Unsupported
            return {name: _sample(plan, rng, budget, depth + 1) for name, plan in props.items()
                    if name in required or rng.choice((True, False))}
    return None


def _text(value) -> str:
    return str(value).lower() if type(value) is bool else str(value)


def cases(document: dict, seed: int):
    """Yield a deterministic, capped sequence from the framework's OpenAPI subset."""
    rng = random.Random(seed)
    count = 0
    for template, methods in sorted(document["paths"].items()):
        for method, spec in sorted(methods.items()):
            if method not in _METHODS or _JSON not in spec.get("responses", {}).get("200", {}).get("content", {}):
                continue
            body_schema = spec.get("requestBody", {}).get("content", {}).get(_JSON, {}).get("schema")
            for variant in range(3 if body_schema is not None else 2):
                path = {}
                query = {}
                budget = [512]
                try:
                    for arg in spec.get("parameters", ()):
                        place = arg["in"]
                        if place == "path" or place == "query" and (arg.get("required") or variant):
                            value = _text(_sample(arg["schema"], rng, budget))
                            (path if place == "path" else query)[arg["name"]] = value
                    actual = _PARAM.sub(lambda m: quote(path[m[1]], safe=""), template)
                    if query:
                        actual += "?" + urlencode(query)
                    malformed = body_schema is not None and variant == 2
                    if malformed:
                        body = b"{"
                    elif body_schema is not None:
                        body = json.dumps(_sample(body_schema, rng, budget), allow_nan=False).encode()
                    else:
                        body = b""
                except (KeyError, Unsupported):
                    continue
                if len(body) > 65_536 or len(actual) > 8_192:
                    continue
                count += 1
                if count > _LIMIT:
                    raise CliError("This app exceeds the 512-case contract test budget. Test smaller app units.")
                yield Case(method.upper(), template, actual, body, body_schema is not None, malformed, spec)


def matches(value, schema: dict, document: dict, depth: int = 0) -> bool:
    """Check emitted response schemas, including local component references."""
    if depth >= 32:
        return False
    def same(item, plan):
        return matches(item, plan, document, depth + 1)

    if ref := schema.get("$ref"):
        prefix = "#/components/schemas/"
        target = document.get("components", {}).get("schemas", {}).get(ref.removeprefix(prefix))
        return ref.startswith(prefix) and target is not None and same(value, target)
    if options := schema.get("anyOf"):
        return any(same(value, part) for part in options)
    if "enum" in schema and not any(type(value) is type(item) and value == item for item in schema["enum"]):
        return False
    kind = schema.get("type")
    if kind is not None:
        alternatives = kind if isinstance(kind, list) else [kind]
        if not any(name in _TYPES and _TYPES[name](value) for name in alternatives):
            return False
    if isinstance(value, list):
        if not schema.get("minItems", 0) <= len(value) <= schema.get("maxItems", len(value)):
            return False
        prefix = schema.get("prefixItems", ())
        return all(same(item, prefix[i] if i < len(prefix) else schema.get("items", {}))
                   for i, item in enumerate(value))
    if isinstance(value, dict):
        if not set(schema.get("required", ())).issubset(value):
            return False
        props = schema.get("properties", {})
        extra = schema.get("additionalProperties", {})
        return all((key in props and same(item, props[key])) or
                   (key not in props and extra is not False and
                    (extra is True or same(item, extra))) for key, item in value.items())
    if isinstance(value, str):
        if not schema.get("minLength", 0) <= len(value) <= schema.get("maxLength", len(value)):
            return False
        try:
            match schema.get("format"):
                case "date":
                    return date.fromisoformat(value).isoformat() == value
                case "date-time":
                    return datetime.fromisoformat(value).tzinfo is not None
                case "uuid":
                    return str(UUID(value)) == value.lower()
        except ValueError:
            return False
    if type(value) in (int, float):
        return schema.get("minimum", value) <= value <= schema.get("maximum", value)
    return True


def _failure(case: Case, reply, document: dict) -> str | None:
    if reply.status >= 500:
        return f"HTTP {reply.status} is a server error"
    expected = case.spec["responses"].get(str(reply.status))
    if expected is None:
        return f"HTTP {reply.status} is absent from OpenAPI"
    # A quota is checked before the body, so a documented 429 is right here too.
    if case.malformed and reply.status not in (400, 429):
        return f"malformed JSON returned HTTP {reply.status} instead of HTTP 400"
    headers = {name.lower(): value for name, value in reply.headers}
    mime = headers.get("content-type", "").partition(";")[0].strip().lower()
    if case.method == "HEAD" and not reply.body:
        return None
    media = expected.get("content", {}).get(mime)
    if media is None:
        return "response content type does not match OpenAPI"
    try:
        value = json.loads(reply.body)
    except ValueError:
        return "response is not JSON"
    if not matches(value, media.get("schema", {}), document):
        return "body does not match OpenAPI"
    return None


async def check_app(app, seed: int) -> int:
    """Run generated cases on the app in this worker's isolated database."""
    if app._config.auth is not None:
        raise CliError("Use a dev test app with fixed caller tokens for --fuzz.")
    document = openapi(app)
    made = tuple(cases(document, seed))
    if not made:
        raise CliError("The app has no supported JSON operations to test.")
    failures = checked = skipped = 0
    async with TestApp(app) as client:
        callers = app._tokens
        if (policy := app._graph.policy) is not None:   # with what their roles allow, as the server adds it
            callers = {key: policy.access._caller(caller) or caller for key, caller in callers.items()}
        for case in made:
            headers = [("content-type", _JSON)] if case.json_body else []
            if case.spec.get("security"):
                permission = case.spec.get("x-vector-permission")
                token = next((key for key, caller in callers.items()
                              if not permission or permission in caller.permissions), None)
                if token is None:
                    skipped += 1
                    continue
                headers.append(("authorization", f"Bearer {token}"))
            reply = await client.request(case.method, case.path, headers=headers, body=case.body)
            checked += 1
            if reason := _failure(case, reply, document):
                failures += 1
                if failures <= 16:
                    print(f"{case.method} {case.template} (case {checked}): {reason}")
    print(f"OpenAPI seed {seed}. {checked} checked, {failures} failed, {skipped} without a dev caller.")
    return int(failures != 0 or checked == 0)
