"""An app that uses no mail, no cache and no cloud storage does not load them.

Each module costs memory in every worker for as long as it runs (P47 rule on
peak RSS), so the optional parts load only when an app asks for them.
"""

import subprocess
import sys

UNUSED = (
    "email",  # mail and versioned Sunset headers
    "pickle",  # the query cache
    "tempfile",  # migrations and cloud storage uploads
    "uvloop",  # the event loop, chosen when the app runs
    "vector2.data.cache",
    "vector2.data.group",
    "vector2.data.paging",
    "vector2.mail.message",
    "vector2.mail.send",
    "vector2.storage.azure",
    "vector2.storage.gcs",
    "vector2.storage.s3",
    "vector2.web.health",
    "vector2.web.static",
)

APP = """
import sys
from vector2 import App, Caller, query, unit

@unit(path="/v1/orders")
class Orders:
    @query(path="/")
    async def recent(self, caller: Caller) -> list[int]:
        return [1]

App(Orders, tokens={"t": Caller("blue")}, config={})
print(" ".join(sorted(name for name in sys.modules if name in set(sys.argv[1:]))))
"""


def test_a_plain_app_leaves_optional_parts_unloaded():
    found = subprocess.run(
        [sys.executable, "-c", APP, *UNUSED], capture_output=True, text=True, check=True
    ).stdout.split()
    assert found == []


PARTS = ("accounts", "ai", "authz", "background", "cli", "csvfile", "data", "devtools", "events", "files", "geo", "jobs", "login", "mail",
         "mqtt", "notify", "observe", "ogc", "payments", "protocols", "rag", "storage", "userdata", "webhooks")


def test_the_core_loads_no_other_part():
    """The rule of core/parts.py: a part loads only when the app imports something of it."""
    code = APP.replace("if name in set(sys.argv[1:])", "if name.startswith(tuple(sys.argv[1:]))")
    found = subprocess.run([sys.executable, "-c", code, *(f"vector2.{part}" for part in PARTS)],
                           capture_output=True, text=True, check=True).stdout.split()
    assert found == []


LOGIN = """
import sys
from vector2 import App
from vector2.login import Login, SignIn

App(SignIn, config={"database": {"kind": "sqlite", "name": "x.db"}}, provide=[Login()])
print(" ".join(sorted(name for name in sys.modules if name in set(sys.argv[1:]))))
"""


def test_a_password_only_login_loads_no_two_step_or_passkeys(tmp_path):
    unused = [f"vector2.login.{name}" for name in (
        "two_step", "codes", "passkeys", "webauthn", "cbor", "totp_routes", "passkey_routes", "reset_routes")]
    found = subprocess.run([sys.executable, "-c", LOGIN, *unused], capture_output=True, text=True, check=True,
                           cwd=tmp_path).stdout.split()
    assert found == []


def test_a_passkey_login_loads_no_two_step(tmp_path):
    code = LOGIN.replace("SignIn\n", "PasskeySignIn, SignIn\n").replace("App(SignIn,", "App(SignIn, PasskeySignIn,")
    code = code.replace("Login()", 'Login(passkeys="shop.example.com", origins=("https://shop.example.com",))')
    unused = [f"vector2.login.{name}" for name in ("two_step", "codes", "totp_routes", "reset_routes")]
    found = subprocess.run([sys.executable, "-c", code, *unused], capture_output=True, text=True, check=True,
                           cwd=tmp_path).stdout.split()
    assert found == []


def test_the_mailer_and_cache_still_load_on_use():
    from vector2.core.parts import is_class
    from vector2.data.db import QueryCache  # noqa: F401, reifies the lazy import
    from vector2.mail import Mailer

    assert is_class(Mailer, "vector2.mail.send", "Mailer")
    assert not is_class(int, "vector2.mail.send", "Mailer")
    assert "vector2.data.cache" in sys.modules
