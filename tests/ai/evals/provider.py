"""A stand-in model on loopback that speaks the chat calls of the gateway. What
it says is in the question: `CALL tool {json}` asks for that tool once, and then
it repeats what the tool gave. Anything else is answered with `REPLY:` and the
question."""

import contextlib
import json
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


def _text(content) -> str:
    if isinstance(content, list):
        return " ".join(part.get("text", "") for part in content)
    return content or ""


def reply(messages: list) -> dict:
    last = messages[-1]
    if last["role"] == "tool":
        return {"role": "assistant", "content": "The tool gave: " + _text(last["content"])}
    question = _text(last["content"])
    if "CALL " not in question:
        return {"role": "assistant", "content": "REPLY: " + question}
    name, _, arguments = question.split("CALL ", 1)[1].partition(" ")
    call = {"id": "call_1", "type": "function", "function": {"name": name, "arguments": arguments or "{}"}}
    return {"role": "assistant", "content": None, "tool_calls": [call]}


class _Handler(BaseHTTPRequestHandler):
    def do_POST(self):
        asked = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        message = reply(asked["messages"])
        finish = "tool_calls" if message.get("tool_calls") else "stop"
        body = json.dumps({
            "id": "one", "object": "chat.completion", "created": 0, "model": asked["model"],
            "choices": [{"index": 0, "message": message, "finish_reason": finish}],
            "usage": {"prompt_tokens": 11, "completion_tokens": 7, "total_tokens": 18},
        }).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass


@contextlib.contextmanager
def serving():
    """The address of the stand-in, for `[ai] base_url`."""
    server = ThreadingHTTPServer(("127.0.0.1", 0), _Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        yield f"http://127.0.0.1:{server.server_address[1]}/v1"
    finally:
        server.shutdown()
        server.server_close()
