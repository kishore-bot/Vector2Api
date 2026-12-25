"""`python -m vector2.login.new_key` prints a new signing key for `login.key`, and with
`data` a new key for `login.data`."""

import base64
import sys

from vector2 import _native

if __name__ == "__main__":
    made = _native.new_key() if sys.argv[1:] == ["data"] else _native.SigningKey.generate()
    print(base64.b64encode(made).decode("ascii"))
