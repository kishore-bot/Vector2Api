"""Ready login: accounts in the database, short access tokens, refresh tokens that work
once, cookies and API keys. See docs/dev/login.md.

    @provider
    def login() -> Login:
        return Login(sign_up=True, tenant="acme")

    app = App(Orders, SignIn)
"""

from vector2.login.accounts import CODE_NEEDED, Accounts, Reset, Tokens
from vector2.login.keys import ApiKeys, CreatedKey, KeyInfo, NewKey
from vector2.login.membership import Membership, SignUp, User
from vector2.login.routes import SignIn
from vector2.login.settings import Login, LoginKeys

# Loaded only by an app that uses them.
lazy from vector2.login.passkey_routes import PasskeySignIn
lazy from vector2.login.passkeys import Challenge, NewPasskey, PasskeyInfo, PasskeyLogin
lazy from vector2.login.reset_routes import PasswordReset
lazy from vector2.login.totp_routes import TwoStepSignIn
lazy from vector2.login.two_step import NewSecret

__all__ = ["CODE_NEEDED", "Accounts", "ApiKeys", "Challenge", "CreatedKey", "KeyInfo", "Login", "LoginKeys",
           "Membership", "NewKey", "NewPasskey", "NewSecret", "PasskeyInfo", "PasskeyLogin", "PasskeySignIn",
           "PasswordReset", "Reset", "SignIn", "SignUp", "Tokens", "TwoStepSignIn", "User"]
