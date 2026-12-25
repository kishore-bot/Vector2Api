"""`find_code`: what exists for a task, and where new code for it belongs."""

import math
from collections import Counter
from dataclasses import dataclass, field

from vector2.devtools.context.decisions import Decision
from vector2.devtools.context.index import CodeIndex, Symbol
from vector2.devtools.mcp.project import _credential_marker, _words

MOST_FOUND = 20
MOST_FEATURES = 3
# Fields are found through their class, unless the task names one.
_QUIET = {"field": 0.4, "constant": 0.7, "test": 0.5}
_STOP = frozenset("a an and are as at be by for from how i in is it make my new of on or that the this to we when "
                  "where which with add create implement write change fix code function class".split())


@dataclass(frozen=True, slots=True)
class Found:
    name: str
    kind: str
    file: str
    line: int
    signature: str
    about: str


@dataclass(frozen=True, slots=True)
class Place:
    """A feature that fits the task, and what is public in it for other features."""

    feature: str
    files: list[str]
    public: list[str]
    tests: list[str]


@dataclass(frozen=True, slots=True)
class CodeFound:
    found: list[Found]
    # Best first. Empty: nothing fits, so it is a new feature.
    belongs_to: list[Place]
    decisions: list[Decision]
    # Words of the task that no declaration has. That part is probably new.
    unknown: list[str]
    advice: str
    # False: some files could not be read, so something may be missing here.
    complete: bool
    more: int = field(default=0)


def words_of(text: str) -> list[str]:
    """`OrderItems`, "order items" and `order_item` give the same words."""
    return [_stem(word) for word in _words(text).split("_") if len(word) > 1 and word not in _STOP]


def _stem(word: str) -> str:
    for end, put in (("ies", "y"), ("sses", "ss"), ("ing", ""), ("ed", ""), ("s", "")):
        if word.endswith(end) and len(word) - len(end) >= 3 and not word.endswith(("ss", "us", "is")):
            return word[:-len(end)] + put
    # "change" and "changing", but not "state" and "stats".
    return word.removesuffix("e") if len(word) > 5 else word


def find(index: CodeIndex, decisions: list[Decision], text: str) -> CodeFound:
    """The declarations that fit the words of `text`, or the one with that name."""
    scores = _scores(index, text)
    ranked = sorted(scores, key=lambda symbol: (-scores[symbol], symbol.name))
    places = _places(index, scores)
    names = {symbol.name for symbol in ranked[:MOST_FOUND]}
    wanted = set(words_of(text))
    about = [one for one in decisions if one.status == "active" and (
        names & set(one.about) or len(wanted & set(words_of(f"{one.title} {one.why}"))) >= min(2, len(wanted)))]
    unknown = _unknown(index, text) if ranked else []
    return CodeFound([shown(symbol) for symbol in ranked[:MOST_FOUND]], places, about[:5], unknown,
                     _advice(ranked, places, unknown),
                     not index.unread, max(0, len(ranked) - MOST_FOUND))


def shown(symbol: Symbol) -> Found:
    name = "<redacted>" if _credential_marker(symbol.name) else symbol.name
    return Found(name, symbol.kind, symbol.file, symbol.line, symbol.signature, symbol.about)


def _scores(index: CodeIndex, text: str) -> dict[Symbol, float]:
    if exact := [symbol for name, symbol in index.symbols.items() if f".{name}".endswith(f".{text.strip()}")]:
        return dict.fromkeys(exact, 1.0)
    wanted = set(words_of(text))
    parts = {symbol: (set(words_of(symbol.name.rpartition(".")[2])), set(words_of(symbol.name)),
                      set(words_of(f"{symbol.signature} {symbol.about}"))) for symbol in index.symbols.values()}
    common = Counter(word for own, whole, rest in parts.values() for word in whole | rest)
    found = {}
    for symbol, (own, whole, rest) in parts.items():
        # A rare word says more than one that is everywhere.
        score = sum((3 if word in own else 2 if word in whole else 1 if word in rest else 0)
                    * math.log(1 + len(parts) / common[word]) for word in wanted if common[word])
        if score:
            found[symbol] = score * _QUIET.get(symbol.kind, 1.0) / (1 + 0.1 * len(own - wanted))
    best = max(found.values(), default=0)
    return {symbol: score for symbol, score in found.items() if score >= best / 4}


def _places(index: CodeIndex, scores: dict[Symbol, float]) -> list[Place]:
    totals: Counter[str] = Counter()
    for symbol, score in sorted(scores.items(), key=lambda item: -item[1])[:MOST_FOUND * 2]:
        if (feature := feature_of(symbol.file)) is not None:
            totals[feature] += score
    best = max(totals.values(), default=0)
    return [_place(index, name) for name, total in totals.most_common(MOST_FEATURES) if total >= best / 3]


def feature_of(file: str) -> str | None:
    """`features/orders`, or `services/shop/features/orders`."""
    parts = file.split("/")
    if "features" in parts[:-2] and (at := parts.index("features")) in (0, 2):
        return "/".join(parts[:at + 2])
    return None


def _place(index: CodeIndex, feature: str) -> Place:
    inside = f"{feature}/"
    files = [one.file for one in index.files if one.file.startswith(inside)]
    public = [symbol.name for symbol in index.symbols.values() if symbol.file.startswith(inside)
              and symbol.file.rpartition("/")[2] in ("unit.py", "schemas.py")
              and symbol.kind in ("unit", "dataclass", "route", "contract")]
    tests = {use.file for use in index.uses if use.file.startswith("tests/")
             and index.symbols[use.target].file.startswith(inside)}
    return Place(feature, files[:20], public[:30], sorted(tests)[:10])


def _unknown(index: CodeIndex, text: str) -> list[str]:
    if any(f".{name}".endswith(f".{text.strip()}") for name in index.symbols):
        return []
    known = {word for symbol in index.symbols.values()
             for word in words_of(f"{symbol.name} {symbol.signature} {symbol.about}")}
    return [word for word in dict.fromkeys(_words(text).split("_")) if (stem := words_of(word)) and stem[0] not in known]


def _advice(ranked: list[Symbol], places: list[Place], unknown: list[str]) -> str:
    if unknown:
        return (f"Nothing here is about: {', '.join(unknown)}. Reuse the found code for the rest. A new subject gets its "
                "own feature with create_unit; a part of an existing one goes into its folder.")
    if places:
        return (f"Look at the found code first and reuse it. New code for this belongs in {places[0].feature}/. Other "
                "features may import only its unit.py and schemas.py.")
    if ranked:
        return "Look at the found code first and reuse it. It is outside features/, so ask before you move or copy it."
    return ("Nothing in this project fits. Try other words. When it is really new, make a feature with create_unit: "
            "features/<name>/ gets models.py, schemas.py and unit.py.")
