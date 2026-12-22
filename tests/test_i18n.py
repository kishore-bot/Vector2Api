"""Message catalogs: Accept-Language choice, fallback chain, placeholders, checks."""

import pytest

from vector2.core.errors import Invalid, StartupError
from vector2.core.i18n import Catalog, negotiate


@pytest.mark.parametrize("header, expected", [
    ("de-CH, de;q=0.8, en;q=0.5", "de"),
    ("fr-CA", "fr"),
    ("pt-BR", "pt-BR"),
    ("PT-br;q=0.9, en;q=0.2", "pt-BR"),
    ("ja, en;q=0.7", "en"),
    ("*", "en"),
    ("de;q=0, fr;q=0.4", "fr"),
    (None, "en"),
    ("", "en"),
    ("x" * 600, "en"),
    ("de;q=high, fr", "fr"),
])
def test_negotiate_picks_the_best_known_language(header, expected):
    assert negotiate(header, ["en", "de", "fr", "pt-BR"]) == expected


def test_negotiate_takes_the_highest_quality_first():
    assert negotiate("en;q=0.4, de;q=0.9", ["en", "de"]) == "de"


def test_negotiate_falls_back_to_the_default_for_no_match():
    assert negotiate("ja", ["en", "de"], default="de") == "de"


def write(folder, name, text):
    (folder / f"{name}.toml").write_text(text, encoding="utf-8")


@pytest.fixture
def locales(tmp_path):
    write(tmp_path, "en", '[error]\nnot_found = "There is no such {what}."\nplain = "Something failed."\n'
                          '[mail]\nwelcome = "Hello {name}, your account is ready."\n')
    write(tmp_path, "de", '[error]\nnot_found = "Es gibt kein {what}."\n'
                          '[mail]\nwelcome = "Hallo {name}."\n')
    write(tmp_path, "de-CH", '[error]\nnot_found = "Es gibt kein {what} (CH)."\n')
    return tmp_path


def test_exact_tag_then_language_then_default(locales):
    catalog = Catalog.load(locales)
    assert catalog.text("error.not_found", "de-CH", what="Bestellung") == "Es gibt kein Bestellung (CH)."
    assert catalog.text("error.not_found", "de", what="Bestellung") == "Es gibt kein Bestellung."
    # de-CH has no `plain`, so the language and then English answer.
    assert catalog.text("error.plain", "de-CH") == "Something failed."
    assert catalog.text("error.plain", "fr") == "Something failed."
    assert catalog.text("error.plain") == "Something failed."


def test_missing_placeholder_is_refused_and_extra_values_are_ignored(locales):
    catalog = Catalog.load(locales)
    with pytest.raises(Invalid, match="needs name"):
        catalog.text("mail.welcome", "en")
    assert catalog.text("mail.welcome", "en", name="Member-1", unused="x") == "Hello Member-1, your account is ready."


def test_unknown_key_is_refused(locales):
    with pytest.raises(Invalid, match="no message 'nope'"):
        Catalog.load(locales).text("nope")


def test_missing_report_lists_untranslated_keys(locales):
    catalog = Catalog.load(locales)
    assert catalog.missing() == {"de": ["error.plain"], "de-CH": ["error.plain", "mail.welcome"]}
    assert sorted(catalog.locales) == ["de", "de-CH", "en"]


def test_default_locale_must_exist(tmp_path):
    write(tmp_path, "de", 'hi = "Hallo"\n')
    with pytest.raises(StartupError, match="en.toml"):
        Catalog.load(tmp_path)


def test_other_locale_cannot_add_keys_the_default_lacks(tmp_path):
    write(tmp_path, "en", 'hi = "Hello"\n')
    write(tmp_path, "de", 'hi = "Hallo"\nextra = "Nur Deutsch"\n')
    with pytest.raises(StartupError, match="extra"):
        Catalog.load(tmp_path)


@pytest.mark.parametrize("text", [
    "Hello {name.__class__}",
    "Hello {0}",
    "Hello {ok} and }",
    "Hello {",
])
def test_templates_cannot_run_code_or_use_odd_braces(tmp_path, text):
    write(tmp_path, "en", f'hi = "{text}"\n')
    with pytest.raises(StartupError, match="placeholder"):
        Catalog.load(tmp_path)


def test_bad_tags_and_bad_toml_are_refused(tmp_path):
    with pytest.raises(StartupError, match="language tag"):
        Catalog({"en": {"hi": "Hello"}, "EN_us": {"hi": "x"}})
    write(tmp_path, "en", "hi = \n")
    with pytest.raises(StartupError, match="not valid TOML"):
        Catalog.load(tmp_path)
    with pytest.raises(StartupError, match="no locales folder"):
        Catalog.load(tmp_path / "absent")
