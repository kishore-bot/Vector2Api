"""A model provider on loopback, with the two calls the gateway makes. The vector
of a text counts its words, so texts with the same words are close. A word in a
text makes a broken vector: `WRONGSIZE`, `ZEROVECTOR` or `NANVECTOR`. A text
with `HOLD` is answered once `release` is set."""

import contextlib
import hashlib
import json
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

DIMENSIONS = 256
# Words that mean the same without sharing a letter, for the tests of meaning.
SAME = {"automobile": "car"}


class Seen:
    """What the provider was asked."""

    def __init__(self):
        self.embedded: list[str] = []
        self.chats: list[list] = []
        self.reply = "Answer [1]."
        self.release = threading.Event()


def vector(text: str) -> list[float]:
    if "WRONGSIZE" in text:
        return [1.0] * (DIMENSIONS - 1)
    if "ZEROVECTOR" in text:
        return [0.0] * DIMENSIONS
    if "NANVECTOR" in text:
        return [float("nan")] * DIMENSIONS
    values = [0.0] * DIMENSIONS
    for word in text.lower().split():
        word = word.strip(".,?")
        word = SAME.get(word, word)
        values[int.from_bytes(hashlib.sha256(word.encode()).digest()[:2], "big") % DIMENSIONS] += 1.0
    return values


def _handler(seen: Seen):
    class Handler(BaseHTTPRequestHandler):
        def do_POST(self):
            body = json.loads(self.rfile.read(int(self.headers["content-length"])))
            if self.path.endswith("/embeddings"):
                seen.embedded.extend(body["input"])
                if any("HOLD" in text for text in body["input"]):
                    seen.release.wait(20)
                data = [{"index": at, "embedding": vector(text)} for at, text in enumerate(body["input"])]
                answer = {"data": data}
            else:
                seen.chats.append(body["messages"])
                answer = {"choices": [{"message": {"content": seen.reply}, "finish_reason": "stop"}],
                          "usage": {"prompt_tokens": 10, "completion_tokens": 3}}
            out = json.dumps(answer).encode()
            self.send_response(200)
            self.send_header("content-type", "application/json")
            self.send_header("content-length", str(len(out)))
            self.end_headers()
            self.wfile.write(out)

        def log_message(self, *args):
            pass

    return Handler


@contextlib.contextmanager
def provider():
    """Gives what was seen and the base URL."""
    seen = Seen()
    server = ThreadingHTTPServer(("127.0.0.1", 0), _handler(seen))
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        yield seen, f"http://127.0.0.1:{server.server_address[1]}/v1"
    finally:
        server.shutdown()
        server.server_close()
