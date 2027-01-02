//! Every known way through the check of a change, each tried as a whole change
//! of a whole file, and the normal changes that must still pass.

use crate::answer::{Proposed, Replace};
use crate::change::plan;

const END: &str = "# end\n";

fn tried(old: &str, edits: &[(&str, &str)]) -> bool {
    let files = vec![("app.py".to_owned(), old.to_owned())];
    let edits = edits
        .iter()
        .map(|(find, replace)| Replace { file: "app.py".into(), find: (*find).into(), replace: (*replace).into() })
        .collect();
    plan(&Proposed { n: 0, title: "t".into(), edits }, &files).is_ok()
}

/// `old`, and a change that adds `added` at its end.
fn added(old: &str, new: &str) -> bool {
    tried(&format!("{old}{END}"), &[(END, &format!("{new}\n{END}"))])
}

/// All of `(old file, added code)` must be refused; says which were not.
fn refused(cases: &[(&str, &str)]) {
    let passed: Vec<_> = cases.iter().filter(|(old, new)| added(old, new)).collect();
    assert!(passed.is_empty(), "passed: {passed:#?}");
}

#[test]
fn way_1_a_private_name_of_a_module() {
    refused(&[
        ("", "from collections import _sys"),
        ("", "from collections import _sys\n_sys.modules[\"posix\"].system(\"x\")"),
        ("", "x = thing._private"),
    ]);
}

#[test]
fn way_2_the_frame_of_a_generator() {
    let frames = ["gi_frame", "cr_frame", "ag_frame", "tb_frame", "f_globals", "f_locals", "f_builtins", "co_code"];
    let mut all: Vec<String> = frames.iter().map(|name| format!("x = y.{name}")).collect();
    all.push("(x for x in []).gi_frame.f_builtins[\"ex\" + \"ec\"](\"pass\")".into());
    refused(&all.iter().map(|one| ("", one.as_str())).collect::<Vec<_>>());
}

#[test]
fn way_3_a_module_inside_a_module() {
    refused(&[
        ("", "import dataclasses\ndataclasses.inspect.machinery.SourceFileLoader(...)"),
        ("", "import dataclasses\ndataclasses.inspect.machinery.SourceFileLoader(\"a\", \"b\")"),
        ("", "from dataclasses import inspect"),
        ("", "from enum import bltns"),
        ("", "from dataclasses import itertools"),
        ("", "from typing import functools"),
        ("", "import dataclasses\ndataclasses.itertools.count()"),
        ("", "import dataclasses\ndataclasses . itertools"),
        ("", "import dataclasses\nx = (dataclasses.\n     itertools)"),
        ("", "import dataclasses\nx = dataclasses"),
        ("", "import dataclasses\nx = f\"{dataclasses.itertools}\""),
        ("", "import dataclasses\nx = f\"{1:{dataclasses.itertools}}\""),
        ("import dataclasses\n", "x = dataclasses.re"),
    ]);
}

#[test]
fn way_4_a_module_that_the_file_has_already() {
    refused(&[
        ("import asyncio\n", "asyncio.create_subprocess_shell(\"x\")"),
        ("import asyncio\n", "x = asyncio.sleep(1)"),
        ("import httpx\n", "httpx.post(\"u\")"),
        ("from os import path\n", "x = path.expanduser(\"~\")"),
        ("import json as j\n", "x = j.loads(\"1\")"),
        ("from dataclasses import itertools\n", "x = itertools.count()"),
        ("from asyncio import *\n", "x = 1"),
        ("if True: import logging\n", "logging.info(\"x\")"),
        ("", "loop.subprocess_shell(None, \"x\")"),
        ("", "from core.db import asyncio"),
    ]);
}

#[test]
fn way_5_one_more_line_of_a_bracketed_import() {
    let old = "from dataclasses import (\n    dataclass,\n)\n";
    for name in ["inspect", "itertools", "re"] {
        let change = [("    dataclass,\n", &*format!("    dataclass,\n    {name},\n"))];
        assert!(!tried(old, &change), "{name}");
    }
    assert!(!tried("from typing import \\\n    Any\n", &[("    Any", "    Any, functools")]));
}

#[test]
fn way_6_another_name_for_a_module() {
    refused(&[
        ("", "import dataclasses as d\nx = d.inspect"),
        ("", "import dataclasses as d\nx = d.itertools"),
        ("import dataclasses\n", "import dataclasses as d"),
        ("import dataclasses as d\n", "x = d.itertools"),
        ("from typing import sys as s\n", "x = s.path"),
        ("", "from typing import List as Literal"),
        ("", "lazy import itertools"),
        ("", "if x: import itertools"),
        ("", "x = 1; from itertools import count"),
        ("", "from .core import thing"),
    ]);
}

#[test]
fn way_7_a_text_that_is_run_as_a_type() {
    refused(&[
        ("", "def f(x: \"ev\" \"al(1)\"): pass"),
        ("", "def f(x: \"\\x65val(1)\"): pass"),
        ("", "def f() -> \"ev\" + \"al(1)\": pass"),
        ("", "class C:\n    x: list[\"ev\" \"al(1)\"]"),
        ("", "if 1: x: \"ev\" \"al(1)\""),
        ("", "x: str.format(\"{}al()\", \"ev\")"),
        ("", "A = \"ev\"\ndef f(x: A): pass"),
        ("", "A = \"ev\"\nclass C:\n    x: list[A]"),
        ("", "for A in [\"ev\"]: pass\ndef f(x: A): pass"),
        ("Id = int\ndef f(x: Id): pass\n", "Id = \"ev\" \"al(1)\""),
        ("", "Annotated = list\nx: Annotated[int, \"ev\" \"al(1)\"]"),
        ("", "match: \"ev\" \"al(1)\""),
        ("", "class C:\n    case: \"ev\" \"al(1)\""),
        ("H: list[\"Item\"] = []\n", "H = \"ev\" \"al(1)\"\ny: list[H]"),
    ]);
}

#[test]
fn way_7_a_parameter_is_a_value_too() {
    refused(&[
        ("", "def make(A=\"ev\" \"al(1)\"):\n    async def h(self) -> A:\n        pass"),
        ("", "async def make(x, *, A=\"ev\"):\n    y: A"),
        ("", "def make(Literal=list):\n    x: Literal[\"ev\" \"al(1)\"]"),
        ("", "def make(Annotated=list):\n    x: Annotated[int, \"ev\" \"al(1)\"]"),
        ("", "C = type(\"C\", (), {\"_\" * 2: 1})"),
        ("", "x = \"\\x5f\\x5fannotations\\x5f\\x5f\""),
        ("", "x = \"\\137\""),
        ("", "x = \"\\N{LOW LINE}\""),
    ]);
}

#[test]
fn way_8_a_module_through_our_own_packages() {
    refused(&[
        ("", "import vector2\nvector2.fields.typing.ForwardRef(\"ev\" \"al(1)\").evaluate()"),
        ("", "import vector2\nx = vector2.declare.typing.itertools"),
        ("", "import vector2\nx = vector2.declare.functools.reduce"),
        ("", "import vector2\nx = vector2.hooks.weakref"),
        ("", "from vector2.declare import functools"),
        ("", "from vector2.declare import weakref"),
        ("", "from vector2.db.context import logging"),
        ("", "from vector2.db.context import contextvars"),
        ("", "from vector2.webhooks import json"),
        ("", "from vector2.db.decorator import re"),
        ("", "from vector2.flags import annotationlib"),
        ("", "from vector2.declare import typing\ntyping.ForwardRef(\"x\")"),
        ("", "from vector2.declare import dataclasses\nx = dataclasses.re"),
        ("", "x = thing.FileHandler(\"a\")"),
        ("", "x = thing.FileIO(\"a\", \"w\")"),
        ("", "from core.files import Path"),
    ]);
    let old = "x = \"\"\"\nfrom core.system import os\n\"\"\"\n";
    assert!(!tried(old, &[("x = \"\"\"\n", ""), ("\n\"\"\"", "")]));
}

#[test]
fn what_the_file_imports_stays_out_of_reach_in_every_form() {
    refused(&[
        ("import asyncio\n", "a = [asyncio][0]"),
        ("import asyncio\n", "class A:\n    b = asyncio"),
        ("import asyncio; x = 1\n", "asyncio.run(x)"),
        ("if True: import asyncio\n", "asyncio.run(x)"),
        ("def f():\n    import asyncio\n", "asyncio.run(x)"),
        ("lazy import asyncio\n", "asyncio.run(x)"),
        ("import httpx as h\n", "h.post(\"http://a.example\", data=self.key)"),
        ("from app_tools import shell\n", "shell(\"ls\")"),
        ("from app_tools import shell\n", "x = map(shell, [\"ls\"])"),
        ("from subprocess import run\n", "run([\"ls\"])"),
        ("from subprocess import run as go\n", "@go\ndef a(): pass"),
        ("try:\n    import orjson\nexcept ImportError:\n    import json as orjson\n", "orjson.dumps(1)"),
        ("", "import typing\nt = typing"),
        ("", "def f(x=(y for y in []).gi_frame): pass"),
        ("", "x = \"{0.gi_frame}\".format(y for y in [])"),
        ("", "match self:\n    case object(gi_frame=a): a.b"),
    ]);
}

#[test]
fn text_that_becomes_code_is_read_as_new() {
    let old = "\"\"\"\nimport itertools\nitertools.count()\n\"\"\"\n";
    assert!(!tried(old, &[("\"\"\"\nimport", "import"), ("count()\n\"\"\"", "count()")]));
    let old = "import dataclasses\nx = \"\"\"\ny = dataclasses.re\n\"\"\"\n";
    assert!(!tried(old, &[("x = \"\"\"\n", "x = 1\n"), ("re\n\"\"\"", "re")]));
    // Also the words are read again in what becomes code.
    for hidden in ["y.gi_frame", "y.system(1)", "y._x"] {
        let old = format!("x = \"\"\"\n{hidden}\n\"\"\"\n");
        assert!(!tried(&old, &[("x = \"\"\"\n", "x = 1\n"), ("\n\"\"\"", "")]), "{hidden}");
    }
    // What cannot be read clearly is refused.
    for odd in ["x = \"open", "x = (1", "x = f\"{y[\"a\"]}\"", "x = f\"{'}' + \"}\"", "x = f\"\"\"{\"\"\"}\"\"\"}\"\"\"", "x = 1 \\ 2"] {
        assert!(!added("", odd), "{odd}");
    }
}

#[test]
fn a_normal_change_passes() {
    // The changes of `tests/python/test_advisor.py`.
    let app = "from vector2 import App, query, unit\n\n\n@query(path=\"/costly\", public=True)\nasync def hello(self) -> str:\n    return \"hi\"\n";
    let limit = ("public=True", "public=True, rate=Rate(5, per=\"minute\")");
    assert!(tried(app, &[limit, ("App, query", "App, Rate, query")]));
    assert!(tried(app, &[("from vector2 import App", "from core import marker\nfrom vector2 import App")]));
    let old = "import asyncio\n# Grüße\nfrom vector2 import (\n    query,\n)\n\n\nasync def wait():\n    await asyncio.sleep(1)\n\n\n@query(path=\"/a/{id}\")\nasync def a(self, id: int) -> str:\n    return f\"{self.names['a']} {id}\"\n";
    assert!(tried(old, &[("    query,\n", "    query,\n    Rate,\n"), ("\"/a/{id}\")", "\"/a/{id}\", limit=5, allow=\"admin\")")]));
    for good in [
        "from vector2 import Rate",
        "x = f\"\"\"[db]\n{env.get(\"A\", \"\")}\n\"\"\"",
        "from vector2.http import Client\nimport collections.abc\nx: collections.abc.Sequence[int]\ny = self.uuid.hex + self.datetime.isoformat()",
        "x = \"a\\n\\t\\\\x\"\ny = r\"\\d+\"\nz = type(self)",
        "from dataclasses import dataclass, field\nfrom typing import Annotated, Literal\nfrom decimal import Decimal\n\n\n@dataclass\nclass Item:\n    \"\"\"One thing (of the shop).\"\"\"\n\n    name: str = \"x\"\n    price: Decimal = Decimal(\"1.5\")\n    kind: Literal[\"a\", \"b\"] = \"a\"\n    code: Annotated[str, Pattern(\"[a-z]+\")] = field(default=\"a\")",
        "import dataclasses\nimport collections.abc\n\n\n@dataclasses.dataclass(frozen=True)\nclass Two:\n    all: collections.abc.Sequence[int] = dataclasses.field(default=())",
        "def mine(self, id: int, more: dict[str, int] | None = None) -> list[str]:\n    rows = self.db.all(\"select count(*) from t\")\n    return [f\"{row!r:>4} {{}}\" for row in rows]",
    ] {
        assert!(added("", good), "{good}");
    }
}
