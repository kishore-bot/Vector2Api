"""Request bodies that more than one of the ready units reads."""

from dataclasses import dataclass

from vector2.config.secret import Secret


@dataclass
class Password:
    password: Secret
