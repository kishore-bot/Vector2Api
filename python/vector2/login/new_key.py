"""`python -m vector2.login.new_key` prints a new signing key for `login.key`."""

import base64

from vector2 import _native

if __name__ == "__main__":
    print(base64.b64encode(_native.SigningKey.generate()).decode("ascii"))
