"""`vector.toml`: typed settings, flavors, and the commands that use them."""

import asyncio
import signal
import sys
import textwrap
from pathlib import Path
from typing import Annotated, Literal

import pytest

from vector2 import App, Invalid, Limits, Range, StartupError, _native, query, settings, unit
from vector2.cli.main import main
from vector2.config.settings import Config

VECTOR = str(Path(sys.executable).with_name("vector"))


@settings("shop")
class ShopSettings:
    currency: Literal["EUR", "USD"]
    page: Annotated[int, Range(1, 100)] = 20
    tags: list[str] | None = None


@unit
class Shop:
    settings: ShopSettings

    @query(public=True)
    async def page(self) -> int:
        return self.settings.page


def shop(**config) -> ShopSettings:
    return settings_in(App(Shop, config=config))


def settings_in(app: App) -> ShopSettings:
    return app._graph.values[app._graph.units[Shop]].settings


def test_a_unit_gets_its_settings():
    assert shop(shop={"currency": "EUR"}) == ShopSettings("EUR", 20)
    assert shop(shop={"currency": "USD", "page": 5, "tags": ["a"]}) == ShopSettings("USD", 5, ["a"])
    with pytest.raises(AttributeError):
        shop(shop={"currency": "EUR"}).page = 3


def test_a_flavor_changes_single_values(monkeypatch):
    config = {
        "shop": {"currency": "EUR", "page": 5},
        "flavors": {"release": {"shop": {"page": 50}}},
    }
    assert shop(**config) == ShopSettings("EUR", 5)
    monkeypatch.setenv("VECTOR_FLAVOR", "release")
    assert shop(**config) == ShopSettings("EUR", 50)
    monkeypatch.setenv("VECTOR_FLAVOR", "prod")
    with pytest.raises(StartupError, match="no flavor 'prod'. Use dev, uat, release"):
        shop(**config)


@pytest.mark.parametrize(
    ("config", "message"),
    [
        ({"shop": {}}, r"vector.toml \[shop\]: currency: is required"),
        ({"shop": {"currency": "GBP"}}, r"\[shop\]: currency: must be one of"),
        ({"shop": {"currency": "EUR", "page": 0}}, r"\[shop\]: page: must be"),
        ({"shop": {"currency": "EUR", "page": "5"}}, "page: must be a whole number"),
        ({"shop": {"currency": "EUR", "pge": 5}}, "pge: "),
        ({"shop": {"currency": "EUR"}, "shpo": {}}, r"has \[shpo\], but nothing uses it"),
        ({"shop": {"currency": "EUR"}, "flavors": {"dev": {"shpo": {}}}}, r"has \[shpo\]"),
        ({"shop": {"currency": "EUR"}, "flavors": {"prod": {}}}, r"\[flavors.prod\] is unknown"),
        ({"shop": {"currency": "EUR"}, "flavors": {"dev": {"shop": {"page": 0}}}}, "for dev: page"),
        ({"name": "x"}, "name must be in a section"),
        ({"server": {"port": 99999}, "shop": {"currency": "EUR"}}, r"\[server\]: port"),
        ({"limits": {"max_inflght": 5}, "shop": {"currency": "EUR"}}, r"\[limits\]: max_inflght"),
        ({"limits": {"max_inflight": 0}, "shop": {"currency": "EUR"}}, r"\[limits\]: .*max_inflight"),
    ],
)
def test_mistakes_name_the_place(config, message):
    with pytest.raises(StartupError, match=message):
        shop(**config)


def test_the_same_section_twice():
    @settings("shop")
    class Other:
        page: int = 1

    @unit
    class Second:
        other: Other

    with pytest.raises(StartupError, match=r"ShopSettings and Other both read \[shop\]"):
        App(Shop, Second, config={"shop": {"currency": "EUR"}})


def test_a_class_can_check_itself():
    @settings("span")
    class Span:
        low: int
        high: int

        def __post_init__(self):
            if self.low > self.high:
                raise Invalid("low is above high")

    @unit
    class Uses:
        span: Span

    App(Uses, config={"span": {"low": 1, "high": 2}})
    with pytest.raises(StartupError, match=r"\[span\]: low is above high"):
        App(Uses, config={"span": {"low": 3, "high": 2}})


def test_a_test_can_pass_settings():
    assert settings_in(App(Shop, provide=[ShopSettings("USD", 7)])).page == 7


def test_reserved_names():
    for name in ("server", "limits", "app", "flavors", "my shop"):
        with pytest.raises(ValueError, match="cannot be the name"):
            settings(name)


def test_the_file_wins_over_limits_in_the_code():
    app = App(limits=Limits(max_inflight=7, max_queue=9), config={"limits": {"max_queue": 5}})
    assert (app._limits.max_inflight, app._limits.max_queue) == (7, 5)
    rows = {name: (value, source) for name, value, source in app._config.rows()}
    assert rows["limits.max_inflight"] == ("7", "code")
    assert rows["limits.max_queue"] == ("5", "all flavors")
    assert rows["limits.drain"][1] == "default"


# With a real file

APP = """\
from vector2 import App, query, settings, unit

@settings("shop")
class ShopSettings:
    currency: str
    page: int = 20

@unit
class Shop:
    settings: ShopSettings

    @query(public=True)
    async def page(self) -> int:
        return self.settings.page

app = App(Shop)
"""
TOML = """\
[app]
name = "shop"

[server]
port = 0

[shop]
currency = "EUR"

[flavors.release.shop]
page = 50
"""


@pytest.fixture
def folder(tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    monkeypatch.setattr(sys, "path", list(sys.path))
    monkeypatch.setattr(sys, "modules", dict(sys.modules))
    monkeypatch.setenv("VECTOR_FLAVOR", "")  # so that it is put back afterwards
    monkeypatch.delenv("VECTOR_FLAVOR")
    (tmp_path / "app.py").write_text(APP)
    (tmp_path / "vector.toml").write_text(TOML)
    return tmp_path


def test_the_file_lies_next_to_the_app(folder, monkeypatch, capsys):
    (folder / "other").mkdir()
    monkeypatch.chdir("other")
    assert main(["explain", "../app.py"]) == 0
    assert "ShopSettings  vector.toml [shop]" in capsys.readouterr().out


def test_show_and_diff(folder, capsys):
    assert main(["config", "show"]) == 0
    out = capsys.readouterr().out.splitlines()
    assert 'shop.currency = "EUR"  (all flavors)' in out
    assert "shop.page = 20  (default)" in out
    assert main(["config", "show", "--flavor", "release"]) == 0
    assert "shop.page = 50  (release)" in capsys.readouterr().out.splitlines()
    assert main(["config", "diff", "dev", "release"]) == 0
    assert capsys.readouterr().out == "shop.page: 20 -> 50\n"


def test_check_looks_at_every_flavor(folder, capsys):
    assert main(["check"]) == 0
    (folder / "vector.toml").write_text(TOML.replace("page = 50", 'page = "many"'))
    capsys.readouterr()
    sys.modules.pop("app")
    assert main(["check"]) == 1
    assert "vector.toml [shop] for release: page: must be a whole number" in capsys.readouterr().out


@pytest.mark.parametrize(
    ("text", "message"),
    [
        (None, "error: ShopSettings needs [shop], but there is no vector.toml"),
        ("[shop]\ncurrency = 2026-12-20T10:00:00Z\n[flavors]\nx=1", "flavors.x must be in a section"),
        ("[shop]\npage = nan\ncurrency='x'", "error: vector.toml [shop]: "),
    ],
)
def test_a_bad_file_has_no_traceback(folder, capsys, text, message):
    path = folder / "vector.toml"
    path.unlink() if text is None else path.write_text(text)
    assert main(["check"]) == 1
    err = capsys.readouterr().err
    assert message in err and "Traceback" not in err, err


def test_check_reports_malformed_toml_without_source_content(folder, capsys):
    (folder / "vector.toml").write_text("[shop")
    assert main(["check"]) == 1
    out, err = capsys.readouterr()
    assert "vector.toml:1: Invalid TOML" in out
    assert err == ""


def test_run_needs_a_certificate(folder, capsys):
    assert main(["run"]) == 1
    assert "server.cert: set cert and key in [server]" in (
        capsys.readouterr().err
    )
    (folder / "vector.toml").write_text(TOML + '[flavors.release.server]\ncert = "a.pem"\n')
    sys.modules.pop("app")
    assert main(["run"]) == 1
    assert "server.cert: set cert and key" in capsys.readouterr().err


@pytest.mark.parametrize("workers", [1, 2])
async def test_run_serves_the_release_flavor(folder, tls, workers):
    server = textwrap.dedent(f"""
        [flavors.release.server]
        workers = {workers}
        cert = "{tls.cert}"
        key = "{tls.key}"
    """)
    (folder / "vector.toml").write_text(TOML + server)
    process = await asyncio.create_subprocess_exec(
        *(VECTOR, "run"), stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.STDOUT
    )
    try:
        async with asyncio.timeout(20):
            line = (await process.stdout.readline()).decode()
            # The line that says which host serves, and why.
            assert line.startswith("vector run: the Python host serves"), line
            line = (await process.stdout.readline()).decode()
            assert line.startswith("listening on https://127.0.0.1:"), line
            assert ("2 workers" in line) == (workers == 2), line
            url = line.split()[2] + "/shop/page"
            answer = await asyncio.to_thread(_native.call, "GET", url, [], b"", tls.cert, 10)
            assert (answer[0], answer[2]) == (200, b"50")
            process.send_signal(signal.SIGTERM)
            assert await process.wait() == 0
    finally:
        if process.returncode is None:
            process.kill()


def test_every_flavor_sees_the_same_classes():
    config = Config({"server": {"workers": 2}, "flavors": {"uat": {"server": {"workers": 3}}}})
    assert config.server.workers == 2
    assert config.for_flavor("uat").server.workers == 3
    assert config.flavors == ("dev", "uat")


DATABASE = {"name": "shop", "user": "shop"}


def test_database_settings() -> None:
    assert Config({}).database is None
    found = Config({"database": {**DATABASE, "password": "pass-1234", "pool": 5}}).database
    assert found is not None
    assert (found.host, found.port, found.pool, found.wait, found.statement_timeout) == ("127.0.0.1", 5432, 5, 2, 5)
    assert found.password is not None and found.password.reveal() == "pass-1234"
    assert "pass-1234" not in repr(found)


@pytest.mark.parametrize(
    ("change", "message"),
    [
        ({"pool": 0}, "pool: must be at least 1"),
        ({"wait": 0}, "wait: must be at least"),
        ({"tls": "maybe"}, "tls: must be one of"),
        ({"tls": "off", "ca": "ca.pem"}, "`ca` needs TLS"),
        ({"pol": 3}, "pol: is not a known field"),
    ],
)
def test_wrong_database_settings(change: dict, message: str) -> None:
    with pytest.raises(StartupError, match=message):
        Config({"database": DATABASE | change})


def test_a_password_in_the_open_is_refused(tmp_path: Path) -> None:
    file = tmp_path / "vector.toml"
    file.write_text('[database]\nname = "a"\nuser = "b"\npassword = "in-the-open"\n')
    with pytest.raises(StartupError, match="has database.password in the open") as caught:
        Config(file)
    assert "in-the-open" not in str(caught.value)


@pytest.mark.parametrize("flavor", ["uat", "release"])
def test_the_database_of_dev_is_refused_elsewhere(flavor: str) -> None:
    def config(dev: dict, other: dict) -> Config:
        changes = {"dev": {"database": dev}, flavor: {"database": other}}
        return Config({"database": DATABASE, "flavors": changes}, flavor)

    same = [
        ({}, {}),
        ({}, {"host": "localhost"}),
        ({}, {"host": "::1", "user": "somebody"}),
        ({"host": "db.example"}, {"host": "DB.example."}),
        ({"host": "db.example", "port": 6000}, {"host": "db.example", "port": 6000}),
    ]
    for dev, other in same:
        with pytest.raises(StartupError, match=f"{flavor} uses the database of dev"):
            config(dev, other)
    for dev, other in [
        ({}, {"name": "shop_live"}),
        ({}, {"host": "db.example"}),
        ({}, {"port": 5433}),
        ({"name": "shop_dev"}, {}),
    ]:
        assert config(dev, other).database is not None
    # Without a word about it, dev and the others share the base section.
    with pytest.raises(StartupError, match="uses the database of dev"):
        Config({"database": DATABASE}).for_flavor(flavor)
