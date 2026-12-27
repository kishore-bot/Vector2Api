# Translated messages

Install the module with `vector2 install languages --from dist`. Declare the
message names and their placeholders in `vector.toml`.

```toml
[modules]
use = ["languages"]

[languages]
fallback = "en"
available = ["en", "de"]
keys = ["welcome(name)", "items(count)", "error.E_NOT_FOUND"]
```

Create `locales/en.toml` next to `vector.toml`.

```toml
welcome = "Hello {name}"
[items]
one = "{count} item"
other = "{count} items"
[error]
E_NOT_FOUND = "Nothing found"
```

Use the same keys in `locales/de.toml`.

```toml
welcome = "Hallo {name}"
[items]
one = "{count} Artikel"
other = "{count} Artikel"
[error]
E_NOT_FOUND = "Nichts gefunden"
```

Each worker reads these files when it starts. A missing file, missing or
extra key, or a placeholder that differs from the declaration stops startup.
Use up to 32 languages, 256 KiB per file, 512 messages and 16 values per message.
The plural form is `one` for the integer 1 and `other` for every other integer.

```python
from vector2 import query, unit
from vector2.languages import Language

@unit
class Shop:
    @query(public=True)
    def total(self, language: Language, count: int) -> str:
        return language.text("items", count=count)
```

The server chooses a language by `Accept-Language` weight. For example,
`de-AT` can use `de`. Unmatched requests use the fallback. With one language
the server skips the header. The selected tag is available as `language.tag`.
Values passed to `language.text` are inserted literally. Avoid passing untrusted
message keys. A handler that takes `Language` cannot use `share=True` or `once=True` because either could reuse a response in another language.

The answer of a handler that takes `Language`, and an error with a translated
message, carry `Content-Language`. With several languages they also carry
`Vary: Accept-Language`. Other answers, such as files, do not. A declared `error.E_CODE` replaces the message
of that error, including the detail in problem responses. Codes, status and
validation fields stay intact. Error translations take no placeholders.

A declared `error.rule.NAME` replaces the message of each entry of `fields` with that
rule. Declare `error.rule.NAME(limit)` to use `{limit}` in it. See [errors.md](errors.md).
