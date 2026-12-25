"""The small part of CBOR (RFC 8949) that passkeys use: numbers, bytes, text, lists and
maps with their length written first."""

_DEPTH = 4
_ITEMS = 64


def decode(data: bytes, at: int = 0, depth: int = 0) -> tuple[object, int]:
    """The value at `at`, and where the next one starts. `ValueError` for anything else."""
    if depth > _DEPTH or at >= len(data):
        raise ValueError("bad CBOR")
    kind, extra = data[at] >> 5, data[at] & 0x1F
    at += 1
    if extra >= 24:
        if extra > 27:
            raise ValueError("bad CBOR")
        size = 1 << (extra - 24)
        if at + size > len(data):
            raise ValueError("bad CBOR")
        extra = int.from_bytes(data[at:at + size], "big")
        at += size
    match kind:
        case 0:
            return extra, at
        case 1:
            return -1 - extra, at
        case 2 | 3:
            if at + extra > len(data):
                raise ValueError("bad CBOR")
            raw = data[at:at + extra]
            return (raw if kind == 2 else raw.decode("utf-8")), at + extra
        case 4 | 5 if extra <= _ITEMS:
            items = []
            for _ in range(extra * (1 if kind == 4 else 2)):
                value, at = decode(data, at, depth + 1)
                items.append(value)
            if kind == 4:
                return items, at
            keys = items[::2]
            if not all(isinstance(key, int | str) for key in keys) or len(set(keys)) != len(keys):
                raise ValueError("bad CBOR")
            return dict(zip(keys, items[1::2], strict=True)), at
    raise ValueError("bad CBOR")
