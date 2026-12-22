"""Query parameters of OGC API Features: limit, offset, bbox and crs. Bad input is a 400.

Spec versions: OGC API - Features - Part 1: Core 1.0 (paging `limit` and `offset`,
`bbox` as 4 or 6 numbers in WGS 84 longitude and latitude). Part 2 (CRS) is not
built: only CRS84 and EPSG:4326 are accepted, and any other `crs` is refused.
"""

import math

from vector2.core.errors import Invalid
from vector2.geo.types import BBox, GeometryError

DEFAULT_LIMIT = 10
MAX_LIMIT = 1000
MAX_OFFSET = 1_000_000
MAX_BBOX_TEXT = 200
CRS84 = "http://www.opengis.net/def/crs/OGC/1.3/CRS84"
EPSG_4326 = "http://www.opengis.net/def/crs/EPSG/0/4326"


def limit_of(value: object) -> int:
    """A limit above MAX_LIMIT is lowered to it. Zero, negatives and non-numbers are refused."""
    if type(value) is not int:
        raise Invalid("limit must be a whole number")
    if value < 1:
        raise Invalid("limit must be at least 1")
    return min(value, MAX_LIMIT)


def offset_of(value: object) -> int:
    if type(value) is not int or not 0 <= value <= MAX_OFFSET:
        raise Invalid(f"offset must be a whole number from 0 to {MAX_OFFSET}")
    return value


def bbox_of(text: str | None) -> BBox | None:
    """`minx,miny,maxx,maxy` or `minx,miny,minz,maxx,maxy,maxz`. The z values are checked, not filtered."""
    if text is None or text == "":
        return None
    if len(text) > MAX_BBOX_TEXT:
        raise Invalid(f"bbox is longer than {MAX_BBOX_TEXT} characters")
    parts = text.split(",")
    if len(parts) not in (4, 6):
        raise Invalid("bbox needs 4 numbers, or 6 numbers with z: minx,miny,maxx,maxy")
    numbers = []
    for part in parts:
        try:
            value = float(part)
        except ValueError:
            raise Invalid("bbox numbers must be decimal numbers") from None
        if not math.isfinite(value):
            raise Invalid("bbox numbers must be finite")
        numbers.append(value)
    if len(numbers) == 6:
        if numbers[2] > numbers[5]:
            raise Invalid("bbox minimum z must not be larger than maximum z")
        numbers = [numbers[0], numbers[1], numbers[3], numbers[4]]
    try:
        return BBox(*numbers)
    except GeometryError as error:
        raise Invalid(f"bbox: {error}") from None


def crs_of(text: str | None) -> None:
    """Only the default CRS and EPSG:4326 are served, so anything else is refused."""
    if text in (None, "", CRS84, EPSG_4326):
        return
    raise Invalid(f"crs {text!r} is not supported. Use {CRS84} or {EPSG_4326}")
