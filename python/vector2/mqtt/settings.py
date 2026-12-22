"""MQTT broker settings, read from the `[mqtt]` section of `vector.toml`.

The password is a `Secret`: it comes from the vault and is never printed or stored
in a file or record. Release builds require TLS (`StartupError` otherwise).
"""

from typing import Annotated

from vector2.config.secret import Secret
from vector2.config.settings import settings
from vector2.core.errors import StartupError
from vector2.core.unit import Range


@settings("mqtt")
class MqttSettings:
    host: str = "localhost"
    port: Annotated[int, Range(1, 65535)] = 8883
    tls: bool = True
    ca_file: str | None = None
    username: str | None = None
    password: Secret | None = None
    client_id: str = "vector2"
    keepalive: Annotated[int, Range(5, 3600)] = 60
    # MQTT 5 session expiry: the broker keeps unacknowledged QoS 1 messages this long.
    session_expiry_seconds: Annotated[int, Range(60, 604800)] = 86400


def check_transport(config: MqttSettings, *, release: bool) -> None:
    """Refuse plaintext in release. Development may use it, but the caller should log that."""
    if release and not config.tls:
        raise StartupError("mqtt.tls must be true in the release flavor. Set mqtt.tls = true")
    if config.password is not None and not config.tls:
        raise StartupError("mqtt.password is refused without TLS, so it is never sent in clear text")
