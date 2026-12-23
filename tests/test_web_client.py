"""Outgoing HTTP client: address checks, redirects, retries, size limit, header safety."""

import asyncio
import ipaddress
import socket
import threading
import time

import pytest

from vector2.core.errors import VectorError
from vector2.web import client
from vector2.web.client import Client, OutboundError, Response, resolve_target, send_once
from vector2.core.osfs import selector_loop_factory

PUBLIC = "93.184.216.34"


def fake_resolver(*ips):
    def resolve(host, port, type=0, **_):
        infos = []
        literal = host.replace("[", "").replace("]", "")
        try:
            ipaddress.ip_address(literal)
            ips_here = [literal]
        except ValueError:
            ips_here = ips
        for ip in ips_here:
            family = socket.AF_INET6 if ":" in ip else socket.AF_INET
            infos.append((family, socket.SOCK_STREAM, 6, "", (ip, port)))
        return infos
    return resolve


@pytest.mark.parametrize("url", [
    "http://127.0.0.1/x",
    "http://10.0.0.5/",
    "http://172.16.1.1/",
    "http://192.168.1.1/",
    "http://169.254.169.254/latest/meta-data/",
    "http://100.64.0.1/",
    "http://0.0.0.0/",
    "http://[::1]/",
    "http://[::ffff:10.0.0.1]/",
    "http://[fe80::1]/",
    "http://[64:ff9b::a9fe:a9fe]/",  # NAT64 of 169.254.169.254
    "http://[64:ff9b::a00:1]/",  # NAT64 of 10.0.0.1
    "http://[::127.0.0.1]/",  # IPv4-compatible, deprecated
    "http://[fec0::1]/",  # site-local, deprecated
])
def test_private_and_special_addresses_are_refused(url):
    with pytest.raises(OutboundError):
        resolve_target(url, resolve=fake_resolver())


def test_a_name_that_resolves_to_a_private_address_is_refused():
    with pytest.raises(OutboundError):
        resolve_target("https://internal.example/", resolve=fake_resolver("10.1.2.3"))


def test_one_private_address_among_public_ones_is_refused():
    with pytest.raises(OutboundError):
        resolve_target("https://mixed.example/", resolve=fake_resolver(PUBLIC, "127.0.0.1"))


def test_a_public_name_gives_the_checked_address():
    target = resolve_target("https://api.example/v1?x=1", resolve=fake_resolver(PUBLIC))
    assert target.ip == PUBLIC
    assert target.port == 443 and target.path == "/v1?x=1"
    assert target.host == "api.example"


def test_private_addresses_are_allowed_only_when_the_settings_say_so():
    target = resolve_target("http://10.0.0.5:8080/", allow_private=True, resolve=fake_resolver())
    assert target.ip == "10.0.0.5" and target.port == 8080


@pytest.mark.parametrize("url", [
    "ftp://example.com/",
    "file:///etc/passwd",
    "gopher://example.com/",
    "https://user:secret@example.com/",
    "https://user@example.com/",
    "https:///nohost",
    "https://example.com:99999/",
])
def test_bad_urls_are_refused(url):
    with pytest.raises(OutboundError):
        resolve_target(url, resolve=fake_resolver(PUBLIC))


def test_a_name_that_does_not_resolve_is_refused():
    def fail(*args, **kwargs):
        raise socket.gaierror("no such host")
    with pytest.raises(OutboundError):
        resolve_target("https://missing.example/", resolve=fail)


def test_the_error_is_a_vector_error_with_a_code():
    assert issubclass(OutboundError, VectorError)
    assert OutboundError.code == "E_OUTBOUND"


class Recorder:
    """A fake transport. `plan` is a list of answers: a Response, or an exception to raise."""

    def __init__(self, plan):
        self.plan = list(plan)
        self.calls = []

    def __call__(self, target, method, headers, body, timeout, max_bytes):
        self.calls.append((target.ip, target.path, method, body))
        answer = self.plan.pop(0)
        if isinstance(answer, BaseException):
            raise answer
        return answer


def make(transport, sleeps, **changes):
    async def sleep(seconds):
        sleeps.append(seconds)
    args = dict(transport=transport, sleep=sleep, rng=lambda: 0.5, resolve=fake_resolver(PUBLIC),
                backoff=0.1, retries=2)
    args.update(changes)
    return Client(**args)


def run(coro):
    return asyncio.run(coro, loop_factory=selector_loop_factory())


def test_a_get_is_retried_on_503_then_succeeds():
    sleeps = []
    transport = Recorder([Response(503, {}, b""), Response(200, {}, b"ok")])
    reply = run(make(transport, sleeps).request("GET", "https://api.example/"))
    assert reply.status == 200 and reply.body == b"ok"
    assert len(transport.calls) == 2
    assert sleeps == [pytest.approx(0.075)]


def test_retries_stop_after_the_limit_and_return_the_last_answer():
    sleeps = []
    transport = Recorder([Response(503, {}, b"")] * 3)
    reply = run(make(transport, sleeps).request("GET", "https://api.example/"))
    assert reply.status == 503
    assert len(transport.calls) == 3


def test_a_post_is_never_retried():
    sleeps = []
    transport = Recorder([Response(503, {}, b"")])
    reply = run(make(transport, sleeps).request("POST", "https://api.example/", body=b"x"))
    assert reply.status == 503
    assert len(transport.calls) == 1 and sleeps == []


def test_a_network_error_is_retried_for_a_get_and_then_reported():
    sleeps = []
    transport = Recorder([OSError("reset"), OSError("reset"), OSError("reset")])
    with pytest.raises(OutboundError):
        run(make(transport, sleeps).request("GET", "https://api.example/"))
    assert len(transport.calls) == 3


def test_a_network_error_on_a_post_is_not_retried():
    sleeps = []
    transport = Recorder([TimeoutError("slow")])
    with pytest.raises(OutboundError):
        run(make(transport, sleeps).request("POST", "https://api.example/", body=b"x"))
    assert len(transport.calls) == 1


def test_a_long_retry_after_is_not_waited_for():
    sleeps = []
    transport = Recorder([Response(429, {"retry-after": "3600"}, b""), Response(200, {}, b"late")])
    reply = run(make(transport, sleeps, backoff_cap=5).request("GET", "https://api.example/"))
    assert reply.status == 429
    assert len(transport.calls) == 1


def test_a_short_retry_after_is_honored():
    sleeps = []
    transport = Recorder([Response(429, {"retry-after": "2"}, b""), Response(200, {}, b"ok")])
    run(make(transport, sleeps, backoff_cap=5).request("GET", "https://api.example/"))
    assert sleeps[0] >= 2


def test_a_redirect_to_a_private_address_is_refused_before_connecting():
    transport = Recorder([Response(302, {"location": "http://10.0.0.9/admin"}, b"")])
    with pytest.raises(OutboundError):
        run(make(transport, []).request("GET", "https://api.example/"))
    assert len(transport.calls) == 1  # only the first hop connected


def test_a_redirect_to_a_public_address_is_followed_and_checked():
    transport = Recorder([Response(301, {"location": "/moved"}, b""), Response(200, {}, b"here")])
    reply = run(make(transport, []).request("GET", "https://api.example/old"))
    assert reply.body == b"here"
    assert transport.calls[1][1] == "/moved"


def test_too_many_redirects_are_refused():
    transport = Recorder([Response(302, {"location": "/again"}, b"")] * 10)
    with pytest.raises(OutboundError):
        run(make(transport, [], max_redirects=2).request("GET", "https://api.example/"))
    assert len(transport.calls) == 3


def test_a_303_turns_a_post_into_a_get_and_drops_the_body():
    transport = Recorder([Response(303, {"location": "/done"}, b""), Response(200, {}, b"")])
    run(make(transport, []).request("POST", "https://api.example/", body=b"data"))
    assert transport.calls[1][2] == "GET" and transport.calls[1][3] is None


@pytest.mark.parametrize(("status", "method", "body"), [(301, "QUERY", b"{}"), (302, "QUERY", b"{}"),
                                                         (303, "GET", None)])
def test_a_query_keeps_its_method_and_body_except_after_a_303(status, method, body):
    transport = Recorder([Response(status, {"location": "/next"}, b""), Response(200, {}, b"")])
    run(make(transport, []).request("QUERY", "https://api.example/", body=b"{}"))
    assert transport.calls[1][2] == method and transport.calls[1][3] == body


def test_an_unknown_method_is_refused():
    with pytest.raises(OutboundError):
        run(make(Recorder([]), []).request("TRACE", "https://api.example/"))


def test_header_injection_is_refused_before_connecting():
    target = resolve_target("https://api.example/", resolve=fake_resolver(PUBLIC))
    for headers in ({"X-A": "1\r\nX-Evil: 1"}, {"X-A\n": "1"}, {"Host": "other.example"}, {"Content-Length": "0"}):
        with pytest.raises(OutboundError):
            send_once(target, "GET", headers, None, 1.0, 1024)


def test_the_response_size_limit_is_enforced_on_a_real_loopback_server():
    server = socket.socket()
    server.bind(("127.0.0.1", 0))
    server.listen(1)
    port = server.getsockname()[1]

    def serve():
        try:
            conn, _ = server.accept()
        except OSError:
            return
        with conn:
            try:
                conn.recv(65536)
                conn.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: 2000000\r\nConnection: close\r\n\r\n" + b"x" * 2_000_000)
            except OSError:
                pass  # the client stopped reading, as it should

    thread = threading.Thread(target=serve, daemon=True)
    thread.start()
    target = client.Target("http", "localhost", port, "/", "127.0.0.1")
    try:
        with pytest.raises(OutboundError):
            send_once(target, "GET", {}, None, 5.0, 1000)
    finally:
        server.close()
        thread.join(timeout=5)


def test_a_slow_drip_server_cannot_hold_the_call_past_its_deadline():
    server = socket.socket()
    server.bind(("127.0.0.1", 0))
    server.listen(1)
    port = server.getsockname()[1]

    def drip():
        try:
            conn, _ = server.accept()
        except OSError:
            return
        with conn:
            try:
                conn.recv(65536)
                conn.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: 100000\r\nConnection: close\r\n\r\n")
                for _ in range(200):
                    conn.sendall(b"x")
                    time.sleep(0.05)
            except OSError:
                pass  # the client gave up, as it should

    thread = threading.Thread(target=drip, daemon=True)
    thread.start()
    target = client.Target("http", "localhost", port, "/", "127.0.0.1")
    started = time.monotonic()
    try:
        with pytest.raises(TimeoutError):
            send_once(target, "GET", {}, None, 0.5, 10_000_000)
        assert time.monotonic() - started < 2.0
    finally:
        server.close()
        thread.join(timeout=5)


def test_the_client_takes_its_limits_from_settings():
    from vector2.web.settings import HttpClientSettings

    settings = HttpClientSettings(timeout=2.5, retries=1, max_response_bytes=1000, max_redirects=3,
                                  allow_private=False)
    built = Client.from_settings(settings, transport=Recorder([]), resolve=fake_resolver(PUBLIC))
    assert built._timeout == 2.5 and built._retries == 1 and built._max_response == 1000
    assert built._max_redirects == 3 and built._allow_private is False


class HeaderRecorder(Recorder):
    """Also keeps the headers of each call."""

    def __call__(self, target, method, headers, body, timeout, max_bytes):
        self.calls.append((target.scheme, target.host, dict(headers)))
        return self.plan.pop(0)


SECRET_HEADERS = {"Authorization": "Bearer s3cret", "Cookie": "sid=1", "Proxy-Authorization": "Basic eA=="}


def test_credentials_are_not_sent_to_another_origin_after_a_redirect():
    transport = HeaderRecorder([Response(302, {"location": "https://evil.example/steal"}, b""),
                                Response(200, {}, b"")])
    run(make(transport, []).request("GET", "https://api.example/", headers={**SECRET_HEADERS, "X-Ok": "1"}))
    assert transport.calls[0][2]["Authorization"] == "Bearer s3cret"
    sent = {name.lower() for name in transport.calls[1][2]}
    assert transport.calls[1][1] == "evil.example"
    assert not sent & {"authorization", "cookie", "proxy-authorization"}
    assert "x-ok" in sent


def test_credentials_stay_on_a_redirect_within_the_origin():
    transport = HeaderRecorder([Response(301, {"location": "/v2/"}, b""), Response(200, {}, b"")])
    run(make(transport, []).request("GET", "https://api.example/v1/", headers=SECRET_HEADERS))
    assert transport.calls[1][2]["Authorization"] == "Bearer s3cret"


def test_a_redirect_from_https_to_http_is_refused():
    transport = HeaderRecorder([Response(307, {"location": "http://api.example/"}, b"")])
    with pytest.raises(OutboundError):
        run(make(transport, []).request("POST", "https://api.example/", body=b"x"))
    assert len(transport.calls) == 1


@pytest.mark.parametrize("location", ["http://[::1", "https://" + "a" * 64 + ".example/"])
def test_a_bad_redirect_target_is_an_outbound_error(location):
    transport = Recorder([Response(302, {"location": location}, b"")])
    with pytest.raises(OutboundError):
        run(make(transport, [], resolve=socket.getaddrinfo).request("GET", "https://93.184.216.34/"))


def test_a_name_that_cannot_be_encoded_is_an_outbound_error():
    with pytest.raises(OutboundError):
        resolve_target("https://" + "a" * 64 + ".example/")


def test_a_slow_name_lookup_does_not_stop_the_event_loop():
    def slow(host, port, type=0, **_):
        time.sleep(0.3)
        return fake_resolver(PUBLIC)(host, port, type=type)

    async def main():
        ticks = 0

        async def tick():
            nonlocal ticks
            while True:
                await asyncio.sleep(0.01)
                ticks += 1

        ticker = asyncio.create_task(tick())
        try:
            await make(Recorder([Response(200, {}, b"")]), [], resolve=slow).request("GET", "https://api.example/")
        finally:
            ticker.cancel()
        return ticks

    assert run(main()) >= 5


def test_a_path_that_http_cannot_carry_is_an_outbound_error():
    client = Client(resolve=fake_resolver(PUBLIC), retries=0)
    with pytest.raises(OutboundError):
        run(client.request("GET", "https://api.example/\u6f22"))


def test_a_name_lookup_has_a_deadline():
    def stuck(host, port, type=0, **_):
        time.sleep(1.0)
        return fake_resolver(PUBLIC)(host, port, type=type)

    async def main():
        started = time.monotonic()
        with pytest.raises(OutboundError):
            await make(Recorder([Response(200, {}, b"")]), [], resolve=stuck, timeout=0.2).request(
                "GET", "https://api.example/")
        return time.monotonic() - started

    assert run(main()) < 0.9
