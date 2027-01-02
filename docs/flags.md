# Feature flags

Install the `flags` module alongside a database module and add them to `[modules] use`. Set a stable namespace in `vector.toml` and apply the module tables with `vector2 migrate`.

```toml
[flags]
namespace = "shop"
refresh_ms = 2000
new_search = 25
```

Select a named database with `database = "operations"` when needed. Flag defaults are booleans or whole percentages from 0 to 100. The settings can override defaults in each flavor. A setting for an undeclared flag stops startup.
A stored override of a flag that the code no longer has is ignored, so a flag can
be removed from the code first and cleared afterwards.

```python
from vector2 import query, unit
from vector2.flags import flags

@flags
class Features:
    new_search: bool = False

@unit
class Search:
    features: Features

    @query
    def enabled(self) -> bool:
        return self.features.new_search
```

A user override takes precedence over a tenant override, then the default applies. The fleet assigns each user and flag a stable percentage bucket. A check needs a verified tenant. Routes using flags cannot use `share=True`.

Call `POST /flags` with a token that has `flags:manage` and a JSON body such as `{"name":"new_search","user":"member-1","value":true}`. Omit `user` to change the caller's tenant. Give `null` as the value to clear the override. The request works from `vector2 call` too. The authenticated tenant and actor are recorded with the time of each change.

A namespace holds 16,384 overrides. A tenant can add one only while it holds fewer than are still free, so one tenant gets at most half (8,192) and cannot keep the others from setting theirs. Changing or clearing an override always works.

Each worker refreshes independently. Read `vector2.flags.age()` for the seconds since its snapshot was checked. A failed refresh keeps the last verified values, however long the database is away,
so that a switch does not turn by itself. The log warns when they are older than one
minute, then every ten minutes, and once when the database answers again. An app must be able to read its first snapshot before serving.
