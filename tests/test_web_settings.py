"""The web sections of vector.toml: read, checked, and refused in release when unsafe."""

import pytest

from vector2.config.secret import Secret
from vector2.config.settings import Config
from vector2.core.errors import StartupError
from vector2.web import cors
from vector2.web.settings import SECTIONS, read_web, upload_folder


class FakeConfig:
    """Stands in for `Config` where a Secret must be given as an object."""

    def __init__(self, sections, flavor="dev"):
        self.sections = sections
        self.flavor = flavor

    def read(self, name, cls):
        return cls(**self.sections[name])


def settings_of(data, flavor="dev"):
    return read_web(Config(data, flavor=flavor))


def test_nothing_is_on_without_sections():
    web = settings_of({})
    assert web.cors.origins == frozenset() and not web.cors.any_origin
    assert web.session is None
    assert web.compression.enabled and web.compression.threshold == 1024
    assert web.metrics.enabled is False and web.metrics.public is False
    assert web.http_client.allow_private is False
    assert SECTIONS == ("cors", "session", "compression", "uploads", "http_client", "metrics", "security", "proxy",
                        "etag")
    assert web.security.headers and not web.proxy.trusted and not web.etag.enabled


def test_cors_comes_from_vector_toml():
    web = settings_of({"cors": {"origins": ["https://app.example.com"], "credentials": True}})
    assert cors.allowed(web.cors, "https://app.example.com")
    assert not cors.allowed(web.cors, "https://evil.example.com")


def test_release_refuses_a_wildcard_origin():
    with pytest.raises(StartupError):
        settings_of({"cors": {"origins": ["*"]}}, flavor="release")


def test_wildcard_with_credentials_is_refused_in_every_flavor():
    with pytest.raises(StartupError):
        settings_of({"cors": {"origins": ["*"], "credentials": True}}, flavor="dev")


def test_a_bad_origin_in_vector_toml_stops_startup():
    with pytest.raises(StartupError):
        settings_of({"cors": {"origins": ["https://app.example.com/path"]}})


def test_session_needs_a_long_enough_key_from_the_vault_type():
    web = read_web(FakeConfig({"session": {"key": Secret("k" * 40), "max_age": 600}}))
    assert web.session is not None
    assert web.session.key.reveal() == "k" * 40
    assert web.session.previous_key is None
    assert web.session.same_site == "Lax"


def test_release_refuses_a_public_metrics_endpoint():
    with pytest.raises(StartupError):
        read_web(FakeConfig({"metrics": {"enabled": True, "public": True, "token": Secret("t" * 40)}}, "release"))


def test_a_public_metrics_endpoint_is_allowed_outside_release():
    web = read_web(FakeConfig({"metrics": {"enabled": True, "public": True, "token": Secret("t" * 40)}}, "dev"))
    assert web.metrics.public


@pytest.mark.parametrize("net", ["10.0.0.0/33", "example.com", "10.0.0.1/24/1"])
def test_bad_metrics_networks_are_refused(net):
    with pytest.raises(StartupError):
        settings_of({"metrics": {"allow": [net]}})


@pytest.mark.parametrize("path", ["metrics", "/metrics/"])
def test_metrics_path_must_be_a_plain_absolute_path(path):
    with pytest.raises(StartupError):
        settings_of({"metrics": {"path": path}})


@pytest.mark.parametrize("folder", ["/etc", "../outside", "uploads/../../x", "  "])
def test_upload_folder_stays_inside_the_project(folder):
    with pytest.raises(StartupError):
        settings_of({"uploads": {"folder": folder}})


def test_upload_folder_is_joined_to_the_project_folder(tmp_path):
    web = settings_of({"uploads": {"folder": "data/incoming"}})
    assert upload_folder(web, tmp_path) == tmp_path / "data" / "incoming"


def test_a_file_limit_above_the_total_is_refused():
    with pytest.raises(StartupError):
        settings_of({"uploads": {"max_file_bytes": 200, "max_total_bytes": 100}})


def test_release_refuses_private_outgoing_calls():
    with pytest.raises(StartupError):
        settings_of({"http_client": {"allow_private": True}}, flavor="release")


def test_outgoing_call_limits_are_checked():
    web = settings_of({"http_client": {"timeout": 2.5, "retries": 1}})
    assert web.http_client.timeout == 2.5 and web.http_client.retries == 1
    with pytest.raises(StartupError):
        settings_of({"http_client": {"retries": 99}})


def test_codings_must_be_unique_and_known():
    with pytest.raises(StartupError):
        settings_of({"compression": {"codings": ["gzip", "gzip"]}})
    with pytest.raises(StartupError):
        settings_of({"compression": {"codings": ["deflate"]}})
    assert settings_of({"compression": {"codings": ["gzip"]}}).compression.codings == ["gzip"]


def test_a_web_section_read_by_read_web_is_not_unused():
    config = Config({"cors": {"origins": []}}, flavor="dev")
    read_web(config)
    config.refuse_unused()


def test_the_session_key_declares_a_minimum_length():
    import typing

    from vector2.core.unit import MinLen
    from vector2.web.settings import SessionSettings

    hints = typing.get_type_hints(SessionSettings, include_extras=True)
    assert MinLen(32) in typing.get_args(hints["key"])
