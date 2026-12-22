"""P55 proof: our AsyncAPI 3.0 export passes the official `@asyncapi/parser` (npm).

Needs `node` and an npm folder with @asyncapi/parser: set VECTOR_TEST_ASYNCAPI_NODE_PATH to its
node_modules directory. Skips otherwise. The validator is tests/proof/asyncapi-validate.cjs.
"""

import json
import os
import shutil
import subprocess
from dataclasses import dataclass
from pathlib import Path

import pytest

from vector2 import event, listen, unit
from vector2.api.asyncapi import asyncapi_from_bus
from vector2.events.bus import EventBus

NODE_PATH = os.environ.get("VECTOR_TEST_ASYNCAPI_NODE_PATH")
VALIDATOR = Path(__file__).parent / "proof" / "asyncapi-validate.cjs"

pytestmark = pytest.mark.skipif(
    not (NODE_PATH and shutil.which("node")),
    reason="set VECTOR_TEST_ASYNCAPI_NODE_PATH and install node to run the AsyncAPI parser proof")


@event
@dataclass(frozen=True)
class Placed:
    order_id: int
    note: str = ""


@event
@dataclass(frozen=True)
class Shipped:
    order_id: int


@unit
class Orders:
    publishes = (Placed, Shipped)


@unit
class Mailer:
    @listen(Placed, retries=1)
    async def mail(self, order: Placed) -> None:
        return None


def _validate(tmp_path, document) -> dict:
    path = tmp_path / "asyncapi.json"
    path.write_text(json.dumps(document), encoding="utf-8")
    env = {**os.environ, "NODE_PATH": NODE_PATH}
    done = subprocess.run(["node", str(VALIDATOR), str(path)], capture_output=True, text=True, env=env,
                          timeout=120)
    report = json.loads(done.stdout.strip().splitlines()[-1])
    assert done.returncode == 0, report
    return report


def test_official_parser_accepts_the_export(tmp_path):
    document = asyncapi_from_bus(EventBus.build((Orders, Mailer)))
    report = _validate(tmp_path, document)
    assert report["errors"] == []
    assert report["channels"] == 2  # one channel per declared event


def test_official_parser_refuses_a_broken_document(tmp_path):
    document = asyncapi_from_bus(EventBus.build((Orders, Mailer)))
    document["asyncapi"] = "2.6.0"  # not a 3.0 document: the parser must say so
    path = tmp_path / "broken.json"
    path.write_text(json.dumps(document), encoding="utf-8")
    env = {**os.environ, "NODE_PATH": NODE_PATH}
    done = subprocess.run(["node", str(VALIDATOR), str(path)], capture_output=True, text=True, env=env,
                          timeout=120)
    report = json.loads(done.stdout.strip().splitlines()[-1])
    assert done.returncode != 0 or report["errors"]
