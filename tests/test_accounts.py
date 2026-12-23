"""Built-in accounts: hashing, login, lockout, sessions, password change and reset.

The attack cases: an unknown user must cost the same as a known one, failed
logins lock the account, a reset link works once, and a password change signs
out the old sessions.
"""

import pytest

from vector2.accounts import passwords
from vector2.accounts.guard import Lockout, ResetTokens
from vector2.accounts.service import Accounts, MemoryAccounts, normalize
from vector2.core.errors import Conflict, Forbidden, Invalid
from vector2.web.sessions import Sessions

KEY = b"k" * 32
GOOD = "correct horse battery"
NEW = "a new long passphrase"
FAILED = "The username or password is wrong, or the account is locked. Try again later."


class Clock:
    def __init__(self, now=1_000_000.0):
        self.now = now

    def __call__(self):
        return self.now


@pytest.fixture
def clock():
    return Clock()


@pytest.fixture
def accounts(clock):
    sessions = Sessions(KEY, clock=clock)
    service = Accounts(
        sessions, MemoryAccounts(),
        lockout=Lockout(limit=3, window=60, lock=60, clock=clock),
        resets=ResetTokens(lifetime=600, clock=clock),
        clock=clock,
    )
    service.register("member-1@example.test", GOOD)
    passwords.dummy_hash()  # made once, before any test counts hashing calls
    return service


def test_stored_hash_names_its_parameters_and_verifies():
    stored = passwords.hash_password(GOOD, n=2**10, r=8, p=1)
    assert stored.startswith("scrypt$1024$8$1$")
    assert passwords.verify_password(GOOD, stored) is True
    assert passwords.verify_password(GOOD + "x", stored) is False
    assert passwords.verify_password(None, stored) is False


def test_two_hashes_of_one_password_differ():
    assert passwords.hash_password(GOOD, n=2**10) != passwords.hash_password(GOOD, n=2**10)


@pytest.mark.parametrize("stored", [
    "", "scrypt", "argon2$1$1$1$AA$AA", "scrypt$3$8$1$AAAAAAAAAAAAAAAAAAAAAA$AAAA",
    "scrypt$1024$8$1$not base64!$AAAA", "scrypt$2147483648$8$1$AAAAAAAAAAAAAAAAAAAAAA$AAAA",
    "scrypt$1024$8$1$AAAAAAAAAAAAAAAAAAAAAA$AAAA",
])
def test_malformed_or_too_costly_stored_hashes_never_match(stored):
    assert passwords.verify_password(GOOD, stored) is False


def test_password_policy():
    for bad in ("short", "x" * 1025, 12345):
        with pytest.raises(Invalid):
            passwords.check_policy(bad)
    passwords.check_policy("twelve chars")


def test_username_is_normalised_and_checked():
    assert normalize("  Member-1@Example.TEST ") == "member-1@example.test"
    for bad in ("", "-x", "a b", "a" * 65, 5):
        with pytest.raises(Invalid):
            normalize(bad)


def test_register_refuses_a_taken_name_in_any_case(accounts):
    with pytest.raises(Conflict):
        accounts.register("MEMBER-1@example.test", GOOD)


def test_login_returns_a_session_for_the_right_password(accounts):
    token = accounts.login("member-1@example.test", GOOD)
    assert accounts.session_user(token) == "member-1@example.test"


def test_wrong_and_unknown_users_get_the_same_error_and_both_run_the_hash(accounts, monkeypatch):
    calls = []
    real = passwords._derive

    def spy(*args):
        calls.append(args[1])  # the salt; dummy and real hashes both reach here
        return real(*args)

    monkeypatch.setattr(passwords, "_derive", spy)
    with pytest.raises(Forbidden) as wrong:
        accounts.login("member-1@example.test", "wrong password here")
    with pytest.raises(Forbidden) as unknown:
        accounts.login("absent@example.test", "wrong password here")
    with pytest.raises(Forbidden) as malformed:
        accounts.login("bad name!", None)
    assert str(wrong.value) == str(unknown.value) == str(malformed.value) == FAILED
    assert len(calls) == 3


def test_unknown_user_costs_one_hash_like_a_known_one(accounts, monkeypatch):
    counted = {"n": 0}
    real = passwords._derive

    def count(*args):
        counted["n"] += 1
        return real(*args)

    monkeypatch.setattr(passwords, "_derive", count)
    with pytest.raises(Forbidden):
        accounts.login("absent@example.test", GOOD)
    known = counted["n"]
    counted["n"] = 0
    with pytest.raises(Forbidden):
        accounts.login("member-1@example.test", "wrong password here")
    assert known == counted["n"] == 1


def test_repeated_failures_lock_the_account_even_for_the_right_password(accounts, clock):
    for _ in range(3):
        with pytest.raises(Forbidden):
            accounts.login("member-1@example.test", "wrong password here")
    with pytest.raises(Forbidden) as locked:
        accounts.login("member-1@example.test", GOOD)
    assert str(locked.value) == FAILED
    clock.now += 61
    assert accounts.session_user(accounts.login("member-1@example.test", GOOD)) == "member-1@example.test"


def test_a_correct_login_clears_the_failure_count(accounts):
    for _ in range(2):
        with pytest.raises(Forbidden):
            accounts.login("member-1@example.test", "wrong password here")
    accounts.login("member-1@example.test", GOOD)
    for _ in range(2):
        with pytest.raises(Forbidden):
            accounts.login("member-1@example.test", "wrong password here")
    accounts.login("member-1@example.test", GOOD)  # still not locked: the count restarted


def test_forged_or_foreign_sessions_are_refused(accounts):
    token = accounts.login("member-1@example.test", GOOD)
    tampered = token[:-2] + ("AA" if token[-2:] != "AA" else "BB")
    assert accounts.session_user(tampered) is None
    other = Sessions(b"o" * 32, clock=Clock())
    assert accounts.session_user(other.seal({"uid": "member-1@example.test", "epoch": 0})) is None
    assert accounts.session_user(None) is None


def test_password_change_signs_out_old_sessions(accounts):
    old = accounts.login("member-1@example.test", GOOD)
    accounts.change_password("member-1@example.test", GOOD, NEW)
    assert accounts.session_user(old) is None
    with pytest.raises(Forbidden):
        accounts.login("member-1@example.test", GOOD)
    assert accounts.session_user(accounts.login("member-1@example.test", NEW)) == "member-1@example.test"


def test_password_change_needs_the_old_password(accounts):
    with pytest.raises(Forbidden):
        accounts.change_password("member-1@example.test", "wrong password here", NEW)


def test_reset_for_an_unknown_name_gives_no_token(accounts):
    assert accounts.request_reset("absent@example.test") is None
    assert accounts.request_reset("bad name!") is None


def test_reset_token_works_once_and_signs_out_sessions(accounts):
    old = accounts.login("member-1@example.test", GOOD)
    token = accounts.request_reset("member-1@example.test")
    assert token
    accounts.reset_password(token, NEW)
    assert accounts.session_user(old) is None
    with pytest.raises(Forbidden):
        accounts.reset_password(token, "yet another long one")
    assert accounts.session_user(accounts.login("member-1@example.test", NEW)) == "member-1@example.test"


def test_reset_token_expires(accounts, clock):
    token = accounts.request_reset("member-1@example.test")
    clock.now += 601
    with pytest.raises(Forbidden):
        accounts.reset_password(token, NEW)


def test_weak_new_password_does_not_use_up_the_token(accounts):
    token = accounts.request_reset("member-1@example.test")
    with pytest.raises(Invalid):
        accounts.reset_password(token, "short")
    accounts.reset_password(token, NEW)  # still good


def test_reset_clears_the_lockout(accounts):
    for _ in range(3):
        with pytest.raises(Forbidden):
            accounts.login("member-1@example.test", "wrong password here")
    token = accounts.request_reset("member-1@example.test")
    accounts.reset_password(token, NEW)
    assert accounts.session_user(accounts.login("member-1@example.test", NEW)) == "member-1@example.test"


def test_reset_token_is_not_stored_in_plain_text(accounts):
    token = accounts.request_reset("member-1@example.test")
    assert token not in accounts._resets._pending


def test_logout_clears_the_cookie(accounts):
    header = accounts.logout()
    assert "Max-Age=0" in header and "HttpOnly" in header and "Secure" in header


def test_bounded_guards_drop_the_oldest_entry(clock):
    guard = Lockout(limit=2, window=60, lock=60, capacity=2, clock=clock)
    for name in ("a", "b", "c"):
        guard.failed(name)
    assert guard._strikes.keys() == {"b", "c"}
    tokens = ResetTokens(capacity=1, clock=clock)
    first = tokens.issue("a")
    tokens.issue("b")
    assert tokens.redeem(first) is None


def test_a_hash_that_needs_too_much_memory_is_a_mismatch_not_a_crash():
    # n = 2**17 with r = 8 needs 128 MiB, above the 64 MiB limit. The check must answer False.
    stored = "scrypt$131072$8$1$" + "A" * 22 + "==$" + "A" * 43 + "="
    assert passwords.verify_password(GOOD, stored) is False


def test_a_new_password_ends_every_older_reset_link(accounts):
    # A link sent before a reset or a change (perhaps to a mailbox that was taken over)
    # must not set the password again.
    first = accounts.request_reset("member-1@example.test")
    second = accounts.request_reset("member-1@example.test")
    accounts.reset_password(second, NEW)
    with pytest.raises(Forbidden):
        accounts.reset_password(first, "an attacker's passphrase")
    late = accounts.request_reset("member-1@example.test")
    accounts.change_password("member-1@example.test", NEW, GOOD)
    with pytest.raises(Forbidden):
        accounts.reset_password(late, "an attacker's passphrase")
    assert accounts.session_user(accounts.login("member-1@example.test", GOOD)) == "member-1@example.test"


def test_password_change_failures_count_toward_the_lockout(accounts):
    # A stolen session must not guess the old password without limit.
    for _ in range(3):
        with pytest.raises(Forbidden):
            accounts.change_password("member-1@example.test", "a wrong old password", NEW)
    with pytest.raises(Forbidden):
        accounts.change_password("member-1@example.test", GOOD, NEW)
    with pytest.raises(Forbidden):
        accounts.login("member-1@example.test", GOOD)
