// Unit tests for the newer Studio parts: OpenAPI body shapes, Rust or Python, the route explorer,
// curl, the JSON view, declared routes in the code, save notes, the debug setting and the page CSP.
// No "vscode" import, so they run with plain mocha.

import * as assert from "assert";
import { curlCommand, shellQuote } from "../../core/args";
import { formatBytes, groupByUnit, matches, previewTarget, step } from "../../core/explorer";
import { jsonPieces, statusKind, statusText, MAX_COLORED_CHARS } from "../../core/jsonview";
import { launchConfiguration } from "../../core/launch";
import { declaredLine, operationAt } from "../../core/locate";
import { parseManifest, runsIn } from "../../core/native";
import { coverage, describe as describeSchema, operationSchemas, routeKey, sampleBody, sampleOf } from "../../core/openapi";
import { parseExplain } from "../../core/parse";
import { shareNote } from "../../core/requests";
import { OperationInfo } from "../../core/types";
import { contentSecurityPolicy, studioHtml } from "../../studio/html";

function op(overrides: Partial<OperationInfo> & { name: string }): OperationInfo {
  return {
    unit: overrides.name.split(".")[0],
    method: "GET",
    path: "/x",
    access: "public",
    streams: false,
    essential: false,
    idempotent: false,
    transaction: null,
    middleware: [],
    cache: null,
    rules: {},
    injected: {},
    mcp: true,
    source: null,
    params: { path: [], query: [], body: false },
    ...overrides,
  };
}

// The shapes `vector export openapi` writes for declared row routes (python/vector2/api/openapi.py).
const ITEM_FIELDS = {
  number: { type: "string", "x-vector-max-bytes": 20 },
  shop_id: { anyOf: [{ type: "integer" }, { type: "null" }] },
  qty: { type: "integer", minimum: 0, maximum: 100 },
  state: { enum: ["done", "open"], type: "string" },
};
const DOC = {
  openapi: "3.1.0",
  paths: {
    "/items": {
      post: {
        operationId: "Items.create",
        parameters: [],
        requestBody: {
          required: true,
          content: {
            "application/json": {
              schema: { type: "object", properties: ITEM_FIELDS, required: ["number"], additionalProperties: false },
            },
          },
        },
        responses: { "200": { content: { "application/json": { schema: { type: "object", properties: { id: { type: "integer" } } } } } } },
      },
    },
    "/items/{key}": {
      get: {
        parameters: [{ name: "key", in: "path", required: true, schema: { type: "integer" } }],
        responses: { "200": { content: { "application/json": { schema: { $ref: "#/components/schemas/Item" } } } } },
      },
      patch: {
        parameters: [{ name: "key", in: "path", required: true, schema: { type: "integer" } }],
        requestBody: {
          content: {
            "application/json": {
              schema: {
                type: "object",
                properties: { version: { type: "integer" }, ...ITEM_FIELDS },
                required: ["version"],
              },
            },
          },
        },
        responses: {},
      },
    },
    "/items/recent": {
      get: {
        parameters: [
          { name: "limit", in: "query", required: false, schema: { type: "integer", minimum: 1, maximum: 20 } },
          { name: "cursor", in: "query", required: false, schema: { type: "string" } },
        ],
        responses: {},
      },
    },
  },
  components: { schemas: { Item: { type: "object", properties: { id: { type: "integer" }, number: { type: "string" } } } } },
};

suite("OpenAPI body shapes", () => {
  test("keys a route by method and path, without placeholder names", () => {
    assert.strictEqual(routeKey("patch", "/items/{id}"), "PATCH /items/{}");
    const schemas = operationSchemas(DOC);
    assert.ok(schemas.has(routeKey("PATCH", "/items/{id}")), "the export may rename a placeholder");
    assert.deepStrictEqual([...schemas.keys()].sort(), ["GET /items/recent", "GET /items/{}", "PATCH /items/{}", "POST /items"]);
  });

  test("describes a body in one line, with optional fields, bounds, null and choices", () => {
    const create = operationSchemas(DOC).get("POST /items");
    assert.strictEqual(
      create?.bodyText,
      '{ number: string ≤ 20, shop_id?: integer | null, qty?: integer 0..100, state?: "done" | "open" }',
    );
    assert.strictEqual(create?.answerText, "{ id?: integer }");
  });

  test("follows a $ref to components and gives parameter types", () => {
    const get = operationSchemas(DOC).get("GET /items/{}");
    assert.strictEqual(get?.answerText, "{ id?: integer, number?: string }");
    assert.deepStrictEqual(get?.params, [{ name: "key", in: "path", required: true, type: "integer" }]);
    const page = operationSchemas(DOC).get("GET /items/recent");
    assert.deepStrictEqual(page?.params.map((item) => item.type), ["integer 1..20", "string"]);
    assert.strictEqual(page?.body, null);
    assert.strictEqual(page?.bodyText, "");
  });

  test("an update starts with its required fields only, so Send overwrites nothing by accident", () => {
    const patch = operationSchemas(DOC).get("PATCH /items/{}");
    assert.strictEqual(sampleBody(patch?.body ?? null, DOC, false), '{\n  "version": 0\n}');
    const all = JSON.parse(sampleBody(patch?.body ?? null, DOC, true));
    assert.deepStrictEqual(all, { version: 0, number: "", shop_id: 0, qty: 0, state: "done" });
  });

  test("samples respect defaults, minimums, formats and choices", () => {
    assert.strictEqual(sampleOf({ type: "integer", minimum: 3 }, {}, true), 3);
    assert.strictEqual(sampleOf({ type: "string", default: "x" }, {}, true), "x");
    assert.strictEqual(sampleOf({ type: "string", format: "uuid" }, {}, true), "00000000-0000-0000-0000-000000000000");
    assert.strictEqual(sampleOf({ type: "string", format: "date-time" }, {}, true), "2026-01-01T00:00:00Z");
    assert.strictEqual(sampleOf({ enum: [2, 1] }, {}, true), 2);
    assert.strictEqual(sampleOf({ type: ["boolean", "null"] }, {}, true), false);
    assert.strictEqual(sampleOf({ type: "integer", minimum: -(2 ** 63), maximum: 2 ** 63 }, {}, true), 0, "not -9223372036854776000");
    assert.strictEqual(sampleOf({ type: "integer", maximum: -2 }, {}, true), -2);
    assert.strictEqual(sampleOf({ type: "string", "x-vector-min-bytes": 2 }, {}, true), "xx");
    assert.strictEqual(sampleBody(null, {}, true), "");
  });

  test("a 64-bit range and a zero lower size say nothing, so they are not shown", () => {
    assert.strictEqual(describeSchema({ type: "integer", minimum: -(2 ** 63), maximum: 2 ** 63 }, {}), "integer");
    assert.strictEqual(describeSchema({ type: "string", "x-vector-min-bytes": 0, "x-vector-max-bytes": 1024 }, {}), "string ≤ 1024");
    assert.strictEqual(describeSchema({ type: "integer", minimum: 0 }, {}), "integer ≥ 0");
  });

  test("a document that is not OpenAPI, or a cycle of refs, does not throw", () => {
    assert.strictEqual(operationSchemas("nonsense").size, 0);
    const loop = { components: { schemas: { A: { $ref: "#/components/schemas/A" } } } };
    assert.strictEqual(describeSchema({ $ref: "#/components/schemas/A" }, loop), "any");
  });

  test("coverage tells a matching live document from another app's", () => {
    const schemas = operationSchemas(DOC);
    assert.strictEqual(coverage(schemas, [{ method: "POST", path: "/items" }, { method: "GET", path: "/items/{id}" }]), 1);
    assert.strictEqual(coverage(schemas, [{ method: "GET", path: "/other" }, { method: "POST", path: "/items" }]), 0.5);
  });
});

suite("runs in Rust or needs Python", () => {
  const manifest = `vector2-native 2 sha256:${"a".repeat(64)}\n${JSON.stringify({
    routes: [
      { name: "Items.recent", method: "GET", path: "/items/recent", page: { size: 20 }, row: null, reason: null },
      { name: "Items.one", method: "GET", path: "/items/{id}", page: null, row: { kind: "get" }, reason: null },
      { name: "Items.feed", method: "GET", path: "/items/feed", page: null, row: null, reason: "a stream runs a Python handler" },
    ],
    missing: [{ part: "jobs", reason: "2 jobs, event listeners and relays run in Python" }],
    warnings: ["[pulse] is on: vector2-server records no Pulse traces"],
  })}\n`;

  test("reads the manifest of vector build --native", () => {
    const parsed = parseManifest(manifest);
    assert.strictEqual(parsed.version, 2);
    assert.deepStrictEqual(parsed.routes.map((route) => route.native), [true, true, false]);
    assert.deepStrictEqual(parsed.missing, [{ part: "jobs", reason: "2 jobs, event listeners and relays run in Python" }]);
    assert.throws(() => parseManifest("{}"), /not a vector build --native manifest/);
    assert.throws(() => parseManifest(`vector2-native 2 sha256:${"a".repeat(64)}\n{nope`), /not valid JSON/);
  });

  test("a declared row or page runs in Rust; a handler needs Python, with the manifest's reason", () => {
    const parsed = parseManifest(manifest);
    const one = runsIn(op({ name: "Items.one", native_row: "get", native_page: false }));
    assert.deepStrictEqual([one.rust, one.label], [true, "Rust · get"]);
    const page = runsIn(op({ name: "Items.recent", native_page: true, native_row: null }));
    assert.deepStrictEqual([page.rust, page.label], [true, "Rust · page"]);
    const feed = runsIn(op({ name: "Items.feed", path: "/items/feed", streams: true, native_page: false, native_row: null }), parsed);
    assert.deepStrictEqual([feed.rust, feed.reason], [false, "Needs Python: a stream runs a Python handler."]);
    const handler = runsIn(op({ name: "Items.place", native_page: false, native_row: null }));
    assert.strictEqual(handler.reason, "Needs Python: it runs a Python handler.");
  });

  test("an older CLI that does not say is shown as unknown, not as Python", () => {
    const old = runsIn(op({ name: "Items.place" }));
    assert.strictEqual(old.known, false);
    assert.match(old.reason, /Update the vector CLI/);
  });

  test("explain JSON with declared routes keeps native_page and native_row", () => {
    const info = parseExplain(JSON.stringify({
      version: 1,
      units: [{ name: "Items", source: "app.py:10" }],
      operations: [{ ...op({ name: "Items.one", native_row: "get", native_page: false }), source: null }],
    }));
    assert.strictEqual(info.operations[0].native_row, "get");
    assert.strictEqual(info.operations[0].source, null);
  });
});

suite("declared routes in the code", () => {
  const code = [
    "from vector2 import query, unit",            // 1
    "",                                            // 2
    "@unit",                                       // 3
    "class Items:",                                // 4
    "    \"\"\"Items.\"\"\"",                      // 5
    "    recent = query(Item).newest().page(20)",  // 6
    "",                                            // 7
    "    # the row by its key",                   // 8
    "    one = query(Item).get()",                 // 9
    "    create: object = query(Item).create(",    // 10
    "        Item.number,",                        // 11
    "    )",                                       // 12
    "",                                            // 13
    "@unit",                                       // 14
    "class Other:",                                // 15
    "    one = query(Thing).get()",                // 16
    "    if_equal = one == 2",                     // 17
  ].join("\n");

  test("finds `name = query(...)` in the body of its unit", () => {
    assert.strictEqual(declaredLine(code, "Items", "recent"), 6);
    assert.strictEqual(declaredLine(code, "Items", "one"), 9);
    assert.strictEqual(declaredLine(code, "Items", "create"), 10);
    assert.strictEqual(declaredLine(code, "Other", "one"), 16);
  });

  test("starts at the unit's own line, and stops at the end of the class", () => {
    assert.strictEqual(declaredLine(code, "renamed", "one", 14), 16, "the unit line is its first decorator");
    assert.strictEqual(declaredLine(code, "Items", "missing"), undefined);
    assert.strictEqual(declaredLine(code, "Items", "one", 3), 9);
    assert.strictEqual(declaredLine(code.replace("    one = query(Item).get()", "    pass"), "Items", "one", 3), undefined);
  });

  test("the hover finds a declared route on its own line", () => {
    const operations = [op({ name: "Items.one", source: { file: "app.py", line: 9 } })];
    assert.strictEqual(operationAt(operations, "/proj", "/proj/app.py", 9)?.name, "Items.one");
  });
});

suite("route explorer", () => {
  const items = [
    { name: "Items.recent", unit: "Items", method: "GET", path: "/items/recent", access: "permission items:read", streams: false, mcp: true, rust: true },
    { name: "Items.place", unit: "Items", method: "POST", path: "/items/place", access: "known caller", streams: false, mcp: false, rust: false },
    { name: "Feed.live", unit: "Feed", method: "GET", path: "/feed", access: "public", streams: true, mcp: true, rust: false },
  ];

  test("groups by unit in the app's order, and every word must match", () => {
    assert.deepStrictEqual(groupByUnit(items, "").map((group) => [group.unit, group.items.length]), [["Items", 2], ["Feed", 1]]);
    assert.deepStrictEqual(groupByUnit(items, "items post").map((group) => group.items.map((item) => item.name)), [["Items.place"]]);
    assert.deepStrictEqual(groupByUnit(items, "nothing"), []);
  });

  test("tags match too: rust, python, stream, public", () => {
    assert.deepStrictEqual(items.filter((item) => matches(item, "rust")).map((item) => item.name), ["Items.recent"]);
    assert.deepStrictEqual(items.filter((item) => matches(item, "python")).map((item) => item.name), ["Items.place", "Feed.live"]);
    assert.deepStrictEqual(items.filter((item) => matches(item, "STREAM")).map((item) => item.name), ["Feed.live"]);
    assert.deepStrictEqual(items.filter((item) => matches(item, "public")).map((item) => item.name), ["Feed.live"]);
  });

  test("arrow keys stop at both ends", () => {
    assert.strictEqual(step(-1, 1, 3), 0);
    assert.strictEqual(step(-1, -1, 3), 2);
    assert.strictEqual(step(2, 1, 3), 2);
    assert.strictEqual(step(0, -1, 3), 0);
    assert.strictEqual(step(0, 1, 0), -1);
  });

  test("the address line fills in values and keeps empty placeholders", () => {
    assert.strictEqual(previewTarget("/items/{id}", ["id"], ["limit"], { id: "a b", limit: "5" }), "/items/a%20b?limit=5");
    assert.strictEqual(previewTarget("/items/{id}", ["id"], ["limit"], {}), "/items/{id}");
    assert.strictEqual(formatBytes(10), "10 B");
    assert.strictEqual(formatBytes(1536), "1.5 KB");
    assert.strictEqual(formatBytes(3 * 1024 * 1024), "3.0 MB");
  });
});

suite("curl", () => {
  test("puts in values, the body and the token from the environment, never a token", () => {
    const text = curlCommand({
      method: "PATCH",
      url: "https://localhost:8443/",
      path: "/items/{id}",
      pathParams: ["id"],
      queryParams: ["dry"],
      values: { id: "7", dry: "yes" },
      body: '{"name": "it\'s"}',
      token: true,
    });
    assert.strictEqual(
      text,
      "curl --http3 -X PATCH 'https://localhost:8443/items/7?dry=yes' -H \"authorization: Bearer $VECTOR_TOKEN\"" +
        " -H 'content-type: application/json' --data-raw '{\"name\": \"it'\\''s\"}'",
    );
  });

  test("a route without a body sends none, and a public one no token", () => {
    const text = curlCommand({ method: "GET", url: "https://localhost:8443", path: "/items/recent", body: null });
    assert.strictEqual(text, "curl --http3 -X GET 'https://localhost:8443/items/recent'");
    assert.strictEqual(shellQuote("a'b"), "'a'\\''b'");
  });
});

suite("answer view", () => {
  test("splits JSON into keys, strings, numbers and literals, and keeps every character", () => {
    const text = JSON.stringify({ id: 7, name: "a \"b\"", ok: true, gone: null, list: [-1.5] }, null, 2);
    const pieces = jsonPieces(text);
    assert.strictEqual(pieces.map((piece) => piece.text).join(""), text);
    const kinds = pieces.filter((piece) => piece.kind !== "plain").map((piece) => `${piece.kind}:${piece.text}`);
    assert.deepStrictEqual(kinds, [
      'key:"id"', "number:7", 'key:"name"', 'string:"a \\"b\\""', 'key:"ok"', "literal:true",
      'key:"gone"', "literal:null", 'key:"list"', "number:-1.5",
    ]);
    assert.deepStrictEqual(jsonPieces("[2e-3]").map((piece) => piece.kind), ["plain", "number", "plain"]);
  });

  test("a very large answer stays plain text", () => {
    const big = "x".repeat(MAX_COLORED_CHARS + 1);
    assert.deepStrictEqual(jsonPieces(big), [{ kind: "plain", text: big }]);
  });

  test("status words and colors", () => {
    assert.strictEqual(statusText(404), "404 Not Found");
    assert.strictEqual(statusText(299), "299");
    assert.deepStrictEqual([statusKind(201), statusKind(304), statusKind(409)], ["ok", "warn", "err"]);
  });
});

suite("save notes, debug setting and page", () => {
  test("says commit only when Git does not ignore the file", () => {
    assert.strictEqual(shareNote(".vector/requests/a.json", false), "Saved .vector/requests/a.json. Commit it with the code.");
    assert.match(shareNote(".vector\\requests\\a.json", true), /Git ignores it\. .*\.vector\/\* .*!\.vector\/requests\//);
    assert.strictEqual(shareNote(".vector/api-snapshot.json", null), "Saved .vector/api-snapshot.json.");
  });

  test("debugs the CLI as a module with the project's Python, and falls back to the script", () => {
    const withPython = launchConfiguration("dev", "/p/.venv/bin/vector", "/p/.venv/bin/python", "app.py");
    assert.strictEqual(withPython.module, "vector2.cli.main");
    assert.strictEqual(withPython.python, "/p/.venv/bin/python");
    assert.strictEqual(withPython.program, undefined);
    assert.deepStrictEqual(withPython.args, ["dev", "app.py"]);
    const without = launchConfiguration("dev", "/usr/bin/vector", undefined, "app.py");
    assert.strictEqual(without.program, "/usr/bin/vector");
  });

  test("the page allows no inline script or style and no network", () => {
    const csp = contentSecurityPolicy("vscode-resource:", "abc");
    assert.ok(csp.startsWith("default-src 'none'"));
    assert.ok(!csp.includes("unsafe"));
    assert.ok(csp.includes("connect-src 'none'"));
    const html = studioHtml({ cspSource: "vscode-resource:", nonce: "abc", scriptUri: "s.js", styleUri: "s.css", mediaUri: "media" });
    assert.ok(!/\sstyle=/.test(html), "no style attributes");
    assert.ok(!/https?:\/\//.test(html), "no remote addresses");
    assert.strictEqual((html.match(/<script/g) ?? []).length, 1);
    assert.ok(html.includes('<script nonce="abc" src="s.js">'));
    const ids = [...html.matchAll(/\sid="([^"]+)"/g)].map((match) => match[1]);
    assert.strictEqual(new Set(ids).size, ids.length, "ids are unique");
    // The logo comes from the extension's own media folder, as images the CSP allows.
    assert.ok(html.includes('src="media/mark.svg"') && html.includes('src="media/logo-dark.png"'));
    assert.ok(csp.includes("img-src vscode-resource:"));
    // The header, the live logs and the search are part of the page.
    for (const id of ["q-run", "q-stop", "q-check", "q-build", "strip", "setup", "mode-logs", "log-list", "palette-input"]) {
      assert.ok(ids.includes(id), `#${id} is on the page`);
    }
  });
});
