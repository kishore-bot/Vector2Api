"""Ready login: accounts in the database, short access tokens, refresh tokens that work
once, cookies and API keys. See docs/dev/login.md.

    @provider
    def login() -> Login:
        return Login(sign_up=True, tenant="acme")

    app = App(Orders, SignIn)
"""

from vector2.login.accounts import Accounts, Tokens
from vector2.login.keys import ApiKeys, CreatedKey, KeyInfo, NewKey
from vector2.login.membership import Membership, SignUp, User
from vector2.login.routes import SignIn
from vector2.login.settings import Login, LoginKeys

__all__ = ["Accounts", "ApiKeys", "CreatedKey", "KeyInfo", "Login", "LoginKeys", "Membership", "NewKey", "SignIn",
           "SignUp", "Tokens", "User"]
