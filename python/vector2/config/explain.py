"""`vector config explain <section.field>`: where the value of one setting comes from.

The layers, from weakest to strongest: default, vector.toml, the flavor's table in
vector.toml, and for a secret the secrets file. Vector reads no environment variable
for a setting, and the output says so. A secret is never decrypted or shown: only
`set` or `not set`.
"""

import dataclasses
import json
import typing
from collections.abc import Mapping
from os import PathLike

from vector2.config.rules import find_line
from vector2.config.secret import Secret
from vector2.config.settings import FILE, Config
from vector2.config.vault import Vault
from vector2.core.errors import StartupError

NO_ENVIRONMENT = "Vector reads no environment variable for this setting"


def explain(config: Config, key: str, flavor: str) -> list[str]:
    """The layers of `key` for `flavor`. `config` is the app's config (see `load_app`)."""
    section, dot, field_name = key.partition(".")
    if not dot or not section or not field_name:
        raise StartupError("write the key as section.field, for example: shop.currency")
    cls = config._used.get(section)
    if cls is None:
        raise StartupError(f"the app reads no [{section}] section. Use `vector config show`")
    fields = {field.name: field for field in dataclasses.fields(cls)}
    if field_name not in fields:
        raise StartupError(f"[{section}] has no setting {field_name!r}. Use `vector config show`")
    field = fields[field_name]

    if _is_secret(field.type):
        known = _secret_names(config, flavor)
        status = "set" if f"{section}.{field_name}" in known else "not set"
        return [
            f"{key}  (a secret, flavor {flavor})",
            "  default:  none",
            "  file:     not in vector.toml, a secret is never written there",
            "  flavor:   not in vector.toml, a secret is never written there",
            f"  env:      {NO_ENVIRONMENT}",
            f"  secret:   {status}  (in secrets.toml, the value is never shown)",
        ]

    default = _default_text(field)
    file_text = _layer(config.base.get(section, {}), field_name)
    flavor_text = _layer(config._all_changes.get(flavor, {}).get(section, {}), field_name)
    file_place = find_line(config.folder, (f"[{section}]",), field_name)
    flavor_place = find_line(config.folder, (f"[flavors.{flavor}.{section}]",), field_name)

    if flavor_text is not None:
        effective, source = flavor_text, f"flavor {flavor}"
    elif file_text is not None:
        effective, source = file_text, FILE
    else:
        effective, source = default, "default"
    return [
        f"{key} = {effective}  (from {source})",
        f"  default:  {default}",
        f"  file:     {_with_place(file_text, file_place)}",
        f"  flavor:   {_with_place(flavor_text, flavor_place)}",
        f"  env:      {NO_ENVIRONMENT}",
        "  secret:   not a secret",
    ]


def _is_secret(tp: object) -> bool:
    return tp is Secret or Secret in typing.get_args(tp)


def _secret_names(config: Config, flavor: str) -> set[str]:
    # A config made from a dict (in a test) has no folder, so no secrets file.
    if not isinstance(config.source, (str, PathLike)):
        return set()
    return set(Vault(config.folder, flavor).names())


def _default_text(field: dataclasses.Field) -> str:
    if field.default is not dataclasses.MISSING:
        return _show(field.default)
    if field.default_factory is not dataclasses.MISSING:  # type: ignore[misc]
        return _show(field.default_factory())  # type: ignore[misc]
    return "none (required, no default)"


def _layer(values: Mapping, field_name: str) -> str | None:
    if field_name not in values:
        return None
    return _show(values[field_name])


def _with_place(text: str | None, place: str | None) -> str:
    if text is None:
        return "not set"
    return f"{text}  ({place})" if place else text


def _show(value: object) -> str:
    return json.dumps(value, default=str, ensure_ascii=False)
