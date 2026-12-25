"""WebDAV class 1 (RFC 4918) over `Storage`, as a transport-neutral dispatcher.

    reply = await handle(storage, caller, DavRequest(...), quotas=quotas)

`@command` routes take only POST, PUT, PATCH and DELETE. A `@raw` route takes
any method, including PROPFIND, MKCOL, MOVE, COPY and OPTIONS. It gets a
`Request` (see vector2.core.unit.raw), calls `handle` and returns the `Reply`.
A raw route takes the whole path with `{path:*}`, so one route serves every
depth; the path arrives as one decoded value (see `key_of`).

Supported: OPTIONS, PROPFIND (Depth 0 and 1), GET and HEAD (with one byte
range, RFC 9110), PUT, DELETE, MKCOL (refused, see `_mkcol`), COPY, MOVE,
PROPPATCH (every property is refused with 403) and, when `handle` gets a
`Locks` table, LOCK and UNLOCK (DAV class 2, exclusive write locks, see
vector2.files.locks). Without a table LOCK and UNLOCK are refused with 405,
and only `DAV: 1` is advertised.

Folders are virtual: a folder exists while a file is in it. Every request needs
a permission: `files:read` for reads, `files:write` for changes.
"""

from collections.abc import AsyncIterable, AsyncIterator, Mapping
from dataclasses import dataclass, field
from urllib.parse import quote, unquote, urlsplit
from xml.etree import ElementTree
from xml.sax.saxutils import escape, quoteattr

from vector2.core.errors import Conflict, Forbidden, Invalid, NotFound, Overloaded, VectorError
from vector2.files.http import RangeNotSatisfiable, Reply, download_headers, parse_range, problem, slice_stream
from vector2.files.locks import Locks, timeout_of, token_in
from vector2.files.quota import Quotas
from vector2.storage import paths
from vector2.storage.port import FileRef, TooLarge

ALLOW = "OPTIONS, GET, HEAD, PUT, DELETE, PROPFIND, PROPPATCH, MKCOL, MOVE, COPY"
ALLOW_WITH_LOCKS = ALLOW + ", LOCK, UNLOCK"
READ = frozenset({"OPTIONS", "GET", "HEAD", "PROPFIND"})
WRITE = frozenset({"PUT", "DELETE", "MKCOL", "MOVE", "COPY", "PROPPATCH"})
LOCKING = frozenset({"LOCK", "UNLOCK"})
PROPFIND_BODY_LIMIT = 64 * 1024
# Locks one tenant may hold, so one tenant cannot fill the shared table.
LOCKS_PER_TENANT = 1000
_TEXT = {"content-type": "text/plain; charset=utf-8"}
_XML = {"content-type": 'application/xml; charset="utf-8"'}


@dataclass(frozen=True, slots=True)
class DavRequest:
    """One request. Header names are lower case. `target` is the URL path as the
    client sent it (still percent-encoded). `body` is None when there is none."""

    method: str
    target: str
    headers: Mapping[str, str] = field(default_factory=dict)
    body: AsyncIterable[bytes] | None = None
    host: str | None = None


def key_of(prefix: str, target: str, host: str | None = None) -> str:
    """The storage path of a URL under `prefix`. "" is the root folder.
    The path is percent-decoded once, then checked by `clean_path`, so `%2e%2e`
    and `%252e` are refused. Another host or a non-http scheme is refused."""
    parts = urlsplit(target)
    if parts.scheme and parts.scheme not in ("http", "https"):
        raise Invalid("the destination must be an http or https URL, or a path")
    if parts.netloc and host and parts.netloc.lower() != host.lower():
        raise Forbidden("the destination is on another host")
    raw = parts.path
    if raw != prefix and not raw.startswith(prefix + "/"):
        raise NotFound("this path is not under the WebDAV folder")
    try:
        rest = unquote(raw[len(prefix):], errors="strict")
    except UnicodeDecodeError:
        raise Invalid("the path is not valid UTF-8 after decoding") from None
    rest = rest.strip("/")
    return "" if rest == "" else paths.clean_path(rest)


async def handle(storage, caller, request: DavRequest, *, quotas: Quotas, prefix: str = "/dav",
                 locks: Locks | None = None) -> Reply:
    """Runs one WebDAV request for `caller`. Must run inside a request of that
    caller, because `Storage` takes the tenant from it. Errors come back as replies.
    `locks` turns on LOCK and UNLOCK; without it they are refused."""
    method = request.method.upper()
    try:
        if method not in READ | WRITE | LOCKING:
            return Reply(405, {"allow": ALLOW, **_TEXT}, b"E_METHOD: this method is not supported\n")
        if method in LOCKING and locks is None:
            return Reply(405, {"allow": ALLOW, **_TEXT},
                         b"E_LOCKS: locking is not supported. Clients may mount read-only\n")
        need = "files:read" if method in READ else "files:write"
        if need not in caller.permissions:
            raise Forbidden(f"this needs the {need} permission")
        key = key_of(prefix, request.target, request.host)
        if locks is not None:
            # One table serves every tenant, so each lock is kept under the tenant's folder.
            locks = _TenantLocks(locks, paths.tenant_folder(caller.tenant))
        if locks is not None and method in WRITE and _locked(locks, method, key, request, prefix):
            return Reply(423, _TEXT, b"E_LOCKED: this resource is locked. Send its lock token in the If header\n")
        if method == "OPTIONS":
            dav = "1, 2" if locks is not None else "1"
            allow = ALLOW_WITH_LOCKS if locks is not None else ALLOW
            return Reply(200, {"dav": dav, "allow": allow, "ms-author-via": "DAV"})
        if method == "LOCK":
            return _lock(locks, key, request)
        if method == "UNLOCK":
            return _unlock(locks, key, request)
        if method == "PROPPATCH":
            return await _proppatch(storage, key, request, prefix)
        if method == "PROPFIND":
            return await _propfind(storage, key, request, prefix)
        if method in ("GET", "HEAD"):
            return await _get(storage, key, request, head=method == "HEAD")
        if method == "PUT":
            return await _put(storage, quotas, caller.tenant, key, request)
        if method == "DELETE":
            return await _delete(storage, key)
        if method == "MKCOL":
            return await _mkcol(storage, key, request)
        return await _copy_or_move(storage, quotas, caller.tenant, prefix, key, request, move=method == "MOVE")
    except VectorError as exc:
        return problem(exc)


class _TenantLocks:
    """The lock table as one tenant sees it: every key is put under the tenant's folder."""

    def __init__(self, locks: Locks, folder: str) -> None:
        self._locks = locks
        self._folder = folder

    def _key(self, key: str) -> str:
        return f"{self._folder}/{key}" if key else self._folder

    def take(self, key, timeout):
        if self._locks.held_under(self._folder) >= LOCKS_PER_TENANT:
            raise Overloaded("this tenant holds too many WebDAV locks. Unlock some first")
        return self._locks.take(self._key(key), timeout)

    def refresh(self, key, timeout, if_header):
        return self._locks.refresh(self._key(key), timeout, if_header)

    def release(self, key, token):
        return self._locks.release(self._key(key), token)

    def blocks(self, key, if_header):
        return self._locks.blocks(self._key(key), if_header)

    def blocks_tree(self, key, if_header):
        return self._locks.blocks_tree(self._key(key), if_header)


def _locked(locks: _TenantLocks, method: str, key: str, request: DavRequest, prefix: str) -> bool:
    """Whether a write must wait for a lock: a lock on `key` always counts. DELETE and MOVE
    take the source away, so a lock below it counts. COPY and MOVE replace the destination,
    so its locks count too."""
    if_header = request.headers.get("if")
    if method in ("DELETE", "MOVE") and locks.blocks_tree(key, if_header):
        return True
    if locks.blocks(key, if_header):
        return True
    if method not in ("COPY", "MOVE"):
        return False
    target = request.headers.get("destination")
    if not target:
        return False  # _copy_or_move refuses it
    return locks.blocks_tree(key_of(prefix, target, request.host), if_header)


async def _kind(storage, key: str) -> str | None:
    """"root", "file", "dir", or None when nothing is there."""
    if key == "":
        return "root"
    if await storage.exists(FileRef(key)):
        return "file"
    return "dir" if await storage.list_files(key) else None


async def _propfind(storage, key: str, request: DavRequest, prefix: str) -> Reply:
    depth = request.headers.get("depth", "infinity").strip()
    if depth not in ("0", "1"):
        # RFC 4918 section 9.1: infinite depth is refused with this error element.
        return Reply(403, _XML, b'<?xml version="1.0" encoding="utf-8"?>\n'
                     b'<D:error xmlns:D="DAV:"><D:propfind-finite-depth/></D:error>')
    body = await _read_limited(request.body, PROPFIND_BODY_LIMIT)
    upper = body.upper()
    if b"<!DOCTYPE" in upper or b"<!ENTITY" in upper:
        raise Invalid("the XML body may not hold a DOCTYPE or ENTITY")
    kind = await _kind(storage, key)
    if kind is None:
        raise NotFound("there is no such file or folder")
    entries: list[tuple[str, bool, int]] = []
    if kind == "file":
        entries.append((key, False, await storage.size(FileRef(key))))
    else:
        entries.append((key, True, 0))
        if depth == "1":
            entries.extend(await _children(storage, key))
    responses = "".join(_response(prefix, k, is_dir, size) for k, is_dir, size in entries)
    xml = f'<?xml version="1.0" encoding="utf-8"?>\n<D:multistatus xmlns:D="DAV:">{responses}</D:multistatus>'
    return Reply(207, _XML, xml.encode())


def _lock(locks: Locks, key: str, request: DavRequest) -> Reply:
    """A new exclusive lock, or a refresh when the `If` header holds the token of the lock on `key`."""
    timeout = timeout_of(request.headers.get("timeout"))
    lock = locks.refresh(key, timeout, request.headers.get("if")) or locks.take(key, timeout)
    if lock is None:
        return Reply(423, _TEXT, b"E_LOCKED: this resource is already locked\n")
    xml = ('<?xml version="1.0" encoding="utf-8"?>\n'
           '<D:prop xmlns:D="DAV:"><D:lockdiscovery><D:activelock>'
           '<D:locktype><D:write/></D:locktype><D:lockscope><D:exclusive/></D:lockscope>'
           f'<D:depth>0</D:depth><D:timeout>Second-{int(timeout)}</D:timeout>'
           f'<D:locktoken><D:href>{escape(lock.token)}</D:href></D:locktoken>'
           '</D:activelock></D:lockdiscovery></D:prop>')
    return Reply(200, {"lock-token": f"<{lock.token}>", **_XML}, xml.encode())


def _unlock(locks: Locks, key: str, request: DavRequest) -> Reply:
    token = token_in(request.headers.get("lock-token"))
    if token is None or not locks.release(key, token):
        return Reply(409, _TEXT, b"E_LOCK: no lock on this resource has that token\n")
    return Reply(204)


async def _proppatch(storage, key: str, request: DavRequest, prefix: str) -> Reply:
    """Answers PROPPATCH with 403 for each property it names. No dead properties are stored."""
    kind = await _kind(storage, key)
    if kind is None:
        raise NotFound("there is no such file or folder")
    body = await _read_limited(request.body, PROPFIND_BODY_LIMIT)
    upper = body.upper()
    # A NUL byte means UTF-16 or UTF-32, where the check below cannot see a DOCTYPE.
    if b"\x00" in body or b"<!DOCTYPE" in upper or b"<!ENTITY" in upper:
        raise Invalid("the XML body must be UTF-8 and may not hold a DOCTYPE or ENTITY")
    try:
        root = ElementTree.fromstring(body)
    except ElementTree.ParseError:
        raise Invalid("the PROPPATCH body is not valid XML") from None
    names = [name.tag for action in root if action.tag in ("{DAV:}set", "{DAV:}remove")
             for prop in action for name in prop]
    props = "".join(_prop_element(name) for name in names)
    href = _href(prefix, key, kind != "file")
    xml = ('<?xml version="1.0" encoding="utf-8"?>\n<D:multistatus xmlns:D="DAV:"><D:response>'
           f"<D:href>{escape(href)}</D:href>"
           f"<D:propstat><D:prop>{props}</D:prop><D:status>HTTP/1.1 403 Forbidden</D:status></D:propstat>"
           "</D:response></D:multistatus>")
    return Reply(207, _XML, xml.encode())


def _prop_element(tag: str) -> str:
    """An empty element for a property name in Clark notation (`{namespace}local`)."""
    if tag.startswith("{"):
        namespace, _, local = tag[1:].partition("}")
        return f'<P:{escape(local)} xmlns:P={quoteattr(namespace)}/>'
    return f'<{escape(tag)} xmlns=""/>'


def _href(prefix: str, key: str, is_dir: bool) -> str:
    if not key:
        return prefix + "/"
    href = prefix + "/" + "/".join(quote(part, safe="") for part in key.split("/"))
    return href + "/" if is_dir else href


async def _children(storage, key: str) -> list[tuple[str, bool, int]]:
    """The direct files and subfolders of a folder, each once."""
    out: list[tuple[str, bool, int]] = []
    seen: set[str] = set()
    for ref in await storage.list_files(key if key else ""):
        rest = ref.path[len(key) + 1:] if key else ref.path
        head, slash, _ = rest.partition("/")
        child = f"{key}/{head}" if key else head
        if slash:
            if child not in seen:
                seen.add(child)
                out.append((child, True, 0))
        else:
            out.append((child, False, await storage.size(ref)))
    return out


def _response(prefix: str, key: str, is_dir: bool, size: int) -> str:
    href = prefix + "/" + "/".join(quote(part, safe="") for part in key.split("/")) if key else prefix + "/"
    if is_dir and key:
        href += "/"
    name = key.rsplit("/", 1)[-1]
    rtype = "<D:collection/>" if is_dir else ""
    length = "" if is_dir else f"<D:getcontentlength>{size}</D:getcontentlength>"
    return ("<D:response>"
            f"<D:href>{escape(href)}</D:href>"
            "<D:propstat><D:prop>"
            f"<D:displayname>{escape(name)}</D:displayname>"
            f"<D:resourcetype>{rtype}</D:resourcetype>{length}"
            "</D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat>"
            "</D:response>")


async def _get(storage, key: str, request: DavRequest, *, head: bool) -> Reply:
    kind = await _kind(storage, key)
    if kind is None:
        raise NotFound("there is no such file")
    if kind != "file":
        return Reply(405, {"allow": ALLOW, **_TEXT}, b"E_NOT_A_FILE: a folder has no bytes to download\n")
    ref = FileRef(key)
    size = await storage.size(ref)
    try:
        byte_range = parse_range(request.headers.get("range"), size)
    except RangeNotSatisfiable as exc:
        return problem(exc, {"content-range": f"bytes */{size}", "accept-ranges": "bytes"})
    if byte_range is None:
        headers = {"accept-ranges": "bytes", "content-length": str(size), **download_headers(key)}
        return Reply(200, headers) if head else Reply(200, headers, storage.open(ref))
    start, end = byte_range
    headers = {
        "accept-ranges": "bytes",
        "content-range": f"bytes {start}-{end}/{size}",
        "content-length": str(end - start + 1),
        **download_headers(key),
    }
    if head:
        return Reply(206, headers)
    return Reply(206, headers, slice_stream(storage.open(ref), start, end))


async def _put(storage, quotas: Quotas, tenant: str, key: str, request: DavRequest) -> Reply:
    if key == "":
        return Reply(405, {"allow": ALLOW, **_TEXT}, b"E_ROOT: the root folder is not a file\n")
    if await _kind(storage, key) in ("dir", "root"):
        raise Conflict("a folder has this name")
    text = request.headers.get("content-length")
    if text is None:
        return Reply(411, _TEXT, b"E_LENGTH: PUT needs a Content-Length header\n")
    try:
        length = int(text)
    except ValueError:
        raise Invalid("Content-Length must be a number") from None
    if length < 0 or request.body is None:
        raise Invalid("PUT needs a body with a Content-Length")
    ref = FileRef(key)
    existed = False

    async def growth() -> int:
        nonlocal existed
        existed = await storage.exists(ref)
        return length - (await storage.size(ref) if existed else 0)

    async with quotas.guard(storage, tenant, growth):
        await storage.put(key, _exact(request.body, length))
    return Reply(204 if existed else 201)


async def _exact(body: AsyncIterable[bytes], length: int) -> AsyncIterator[bytes]:
    """Passes the bytes on and fails when they are not exactly `length`, so
    the write is aborted before commit."""
    total = 0
    async for chunk in body:
        total += len(chunk)
        if total > length:
            raise Invalid("the body is longer than Content-Length")
        yield chunk
    if total != length:
        raise Invalid("the body is shorter than Content-Length")


async def _delete(storage, key: str) -> Reply:
    kind = await _kind(storage, key)
    if kind == "root":
        raise Forbidden("the root folder cannot be deleted")
    if kind is None:
        raise NotFound("there is no such file or folder")
    await _remove(storage, key, kind)
    return Reply(204)


async def _remove(storage, key: str, kind: str) -> None:
    if kind == "file":
        await storage.delete(FileRef(key))
        return
    for ref in await storage.list_files(key):
        await storage.delete(ref)


async def _mkcol(storage, key: str, request: DavRequest) -> Reply:
    if request.headers.get("content-length", "0") not in ("", "0"):
        return Reply(415, _TEXT, b"E_BODY: MKCOL with a body is not supported\n")
    if key == "" or await _kind(storage, key) is not None:
        return Reply(405, {"allow": ALLOW, **_TEXT}, b"E_EXISTS: the folder already exists\n")
    # Folders are virtual. An empty one cannot be kept without a marker file that
    # would show up in listings, so this answers 201 and keeps nothing. The folder
    # appears once a file is PUT into it. Clients that create a folder and then
    # upload into it work the same way.
    return Reply(201)


async def _copy_or_move(storage, quotas: Quotas, tenant: str, prefix: str, key: str,
                        request: DavRequest, *, move: bool) -> Reply:
    target = request.headers.get("destination")
    if not target:
        raise Invalid("COPY and MOVE need a Destination header")
    dest = key_of(prefix, target, request.host)
    if key == "":
        raise Forbidden("the root folder cannot be copied or moved")
    if dest == "" or dest == key:
        raise Forbidden("the destination is the root or the same as the source")
    if dest.startswith(key + "/"):
        raise Forbidden("a folder cannot be copied or moved into itself")
    if key.startswith(dest + "/"):
        # Overwrite would delete the destination, and with it the source, before the copy.
        raise Forbidden("a file or folder cannot be copied or moved onto a folder that holds it")
    overwrite = request.headers.get("overwrite", "T").strip().upper()
    if overwrite not in ("T", "F"):
        raise Invalid("Overwrite must be T or F")
    src_kind = await _kind(storage, key)
    if src_kind is None:
        raise NotFound("there is no such file or folder")
    dest_kind = await _kind(storage, dest)
    if dest_kind is not None and overwrite == "F":
        return _destination_exists()
    plan: list[tuple[str, str, int]] = []

    async def growth() -> int:
        # Checked and measured again: another write may have finished while this one waited.
        nonlocal dest_kind, plan
        src_kind = await _kind(storage, key)
        if src_kind is None:
            raise NotFound("there is no such file or folder")
        dest_kind = await _kind(storage, dest)
        plan = await _plan(storage, key, src_kind, dest)
        dest_bytes = await _tree_bytes(storage, dest, dest_kind) if dest_kind is not None else 0
        return sum(size for _, _, size in plan) - dest_bytes

    # Conservative: the copy exists beside the source for a moment, so a move is checked as a copy.
    async with quotas.guard(storage, tenant, growth):
        if dest_kind is not None and overwrite == "F":
            return _destination_exists()
        if dest_kind is not None:
            await _remove(storage, dest, dest_kind)
        for src, dst, _ in plan:
            await storage.put(dst, storage.open(FileRef(src)))
        if move:
            for src, _, _ in plan:
                await storage.delete(FileRef(src))
    return Reply(204 if dest_kind is not None else 201)


def _destination_exists() -> Reply:
    return Reply(412, _TEXT, b"E_EXISTS: the destination exists and Overwrite is F\n")


async def _plan(storage, key: str, kind: str, dest: str) -> list[tuple[str, str, int]]:
    """(source, destination, size) of every file to copy."""
    if kind == "file":
        return [(key, dest, await storage.size(FileRef(key)))]
    out = []
    for ref in await storage.list_files(key):
        rel = ref.path[len(key) + 1:]
        out.append((ref.path, f"{dest}/{rel}", await storage.size(ref)))
    return out


async def _tree_bytes(storage, key: str, kind: str) -> int:
    if kind == "file":
        return await storage.size(FileRef(key))
    total = 0
    for ref in await storage.list_files(key):
        total += await storage.size(ref)
    return total


async def _read_limited(body: AsyncIterable[bytes] | None, limit: int) -> bytes:
    if body is None:
        return b""
    out = bytearray()
    async for chunk in body:
        out += chunk
        if len(out) > limit:
            raise TooLarge(f"the request body is bigger than {limit} bytes")
    return bytes(out)
