"""The C and C++ examples of `native/examples`, compiled with the compiler of the
system, installed as modules and called by a served app."""

import json
import shutil
import subprocess
import sys
from pathlib import Path

import pytest
import vector2
from vector2 import App, _engine, query, unit

ROOT = Path(__file__).resolve().parents[2] / "native"
EXAMPLES = {"hello_c": ("cc", "-std=c17", "hello.c", "Hello from C"),
            "hello_cpp": ("c++", "-std=c++23", "hello.cpp", "Hello from C++")}

if sys.platform != "linux" or not (shutil.which("cc") and shutil.which("c++")):
    pytest.skip("needs Linux and a C and C++ compiler", allow_module_level=True)


@unit(path="/native")
class Native:
    @query(path="/{name}", public=True)
    def say(self, name: str) -> str:
        # The examples answer with JSON as bytes.
        return json.loads(_engine.module_call(f"{name}.say/1", (), None, ""))


@pytest.mark.parametrize("name", EXAMPLES)
async def test_an_example_is_compiled_installed_and_called(serving, name):
    compiler, standard, source, said = EXAMPLES[name]
    folder = Path(vector2.__file__).parent / name
    folder.mkdir()
    try:
        subprocess.run([compiler, standard, "-Wall", "-Wextra", "-Werror", "-fPIC", "-fvisibility=hidden", "-shared",
                        "-I", ROOT / "include", ROOT / "examples" / name / source, "-o", folder / "module.so"], check=True)
        shutil.copy(ROOT / "examples" / name / "module.toml", folder)
        app = App(Native, config=f'[server]\nhttp_tcp = true\n[modules]\nuse = ["{name}"]\n')
        async with serving(app) as (client, _):
            for _ in range(3):
                reply = await client.call("GET", f"/native/{name}")
                assert (reply.status, reply.json) == (200, said)
    finally:
        shutil.rmtree(folder)
