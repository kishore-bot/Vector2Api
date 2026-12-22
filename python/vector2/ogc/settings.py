"""OGC API Features settings, from the `[ogc]` section of `vector.toml`.

Off by default. With `enabled = false` every OGC route answers 404, so an app
that lists the OGC unit but does not turn it on exposes nothing.
"""

from vector2.config.settings import settings


@settings("ogc")
class OgcSettings:
    enabled: bool = False
