"""The P51 proof app: its [files] routes (WebDAV, tus, links) come from vector.toml.
Two dev tokens, two tenants, so the tenant boundary can be checked."""
import pathlib

from vector2 import App
from vector2.core.unit import Caller

WORK = pathlib.Path(__file__).resolve().parent
TOKENS = {
    "proof-token-acme": Caller(tenant="acme", user_id="alice", permissions=("files:read", "files:write")),
    "proof-token-globex": Caller(tenant="globex", user_id="bob", permissions=("files:read", "files:write")),
}
app = App(config=WORK / "vector.toml", tokens=TOKENS)
