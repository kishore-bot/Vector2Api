// Unit tests for the Studio logic: scenarios, API diff, Pulse reading, server-sent events,
// and the load test. No "vscode" import, so they run with plain mocha.

import * as assert from "assert";
import { buildCallArgs } from "../../core/args";
import { ApiShape, diffApi, shapeOf } from "../../core/diff";
import { parseLoad, parsePulse } from "../../core/parse";
import { parseSse } from "../../core/sse";
import { pickRecord, eventRows, sqlRows, timingRows, traceRows } from "../../core/pulse";
import {
  captureVariables,
  evaluateChecks,
  fillTemplate,
  formatCheckLines,
  parseCaptureLines,
  parseCheckLines,
  parseScenario,
  Scenario,
  readPath,
  serializeScenario,
} from "../../core/scenario";
import { OperationInfo, PulseRecord } from "../../core/types";

function shape(overrides: Partial<ApiShape> & { name: string }): ApiShape {
  return {
    method: "GET",
    path: "/orders",
    access: "public",
    streams: false,
    mcp: false,
    pathParams: [],
    requiredQuery: [],
    optionalQuery: [],
    body: false,
    ...overrides,
  };
}

suite("scenario checks and capture lines", () => {
  test("parses status, under, exists and value checks", () => {
    const checks = parseCheckLines("status = 201\nunder = 50\nexists = items.0.id\ntotal = 12\nstate = \"paid\"");
    assert.deepStrictEqual(checks, [
      { kind: "status", equals: 201 },
      { kind: "under", ms: 50 },
      { kind: "exists", path: "items.0.id" },
      { kind: "equals", path: "total", value: 12 },
      { kind: "equals", path: "state", value: "paid" },
    ]);
  });

  test("refuses a line that is not a check, and a status that is not HTTP", () => {
    assert.throws(() => parseCheckLines("just words"), /is not a check/);
    assert.throws(() => parseCheckLines("status = 999"), /HTTP status/);
    assert.throws(() => parseCheckLines("total = paid"), /must be JSON/);
    assert.throws(() => parseCheckLines("items[0] = 1"), /is not a path/);
  });

  test("checks round-trip through the editor text", () => {
    const text = "status = 200\nexists = id\ntotal = 12";
    assert.strictEqual(formatCheckLines(parseCheckLines(text)), text);
  });

  test("captures are name = path, and the name must be a variable", () => {
    assert.deepStrictEqual(parseCaptureLines("orderId = id\nfirst = items.0.name"), {
      orderId: "id",
      first: "items.0.name",
    });
    assert.throws(() => parseCaptureLines("1bad = id"), /not a variable name/);
    assert.throws(() => parseCaptureLines("id"), /is not a capture/);
  });
});

suite("scenario files", () => {
  test("a scenario round-trips and keeps its order", () => {
    const scenario: Scenario = {
      version: 1,
      steps: [
        { request: "place", checks: [{ kind: "status", equals: 201 }], capture: { orderId: "id" } },
        { request: "read", checks: [], capture: {} },
      ],
    };
    assert.deepStrictEqual(parseScenario(serializeScenario(scenario)), scenario);
  });

  test("refuses a file of another version, an empty scenario and a bad request name", () => {
    assert.throws(() => parseScenario('{"version":2,"steps":[]}'), /not a Vector Studio scenario/);
    assert.throws(() => parseScenario('{"version":1,"steps":[]}'), /1 to 50 steps/);
    assert.throws(
      () => parseScenario('{"version":1,"steps":[{"request":"../x","checks":[],"capture":{}}]}'),
      /needs the name of a saved request/,
    );
  });

  test("refuses a check of a kind it does not know", () => {
    assert.throws(
      () => parseScenario('{"version":1,"steps":[{"request":"a","checks":[{"kind":"script"}],"capture":{}}]}'),
      /does not know/,
    );
  });
});

suite("scenario running", () => {
  test("fills {{name}} from captured values and reports what is missing", () => {
    assert.deepStrictEqual(fillTemplate("/orders/{{orderId}}", { orderId: "481" }), { text: "/orders/481", missing: [] });
    assert.deepStrictEqual(fillTemplate("{{a}} {{b}} {{a}}", { a: "1" }), { text: "1  1", missing: ["b"] });
  });

  test("reads a dotted path through objects and arrays", () => {
    const body = { items: [{ id: 7 }], total: 0 };
    assert.deepStrictEqual(readPath(body, "items.0.id"), { found: true, value: 7 });
    assert.deepStrictEqual(readPath(body, "total"), { found: true, value: 0 });
    assert.strictEqual(readPath(body, "items.3.id").found, false);
    assert.strictEqual(readPath(body, "items.id").found, false);
  });

  test("captures values; a text value is kept as text, a number as JSON", () => {
    const body = { id: "A-9", total: 12 };
    assert.deepStrictEqual(captureVariables(body, { orderId: "id", total: "total", missing: "nope" }), {
      orderId: "A-9",
      total: "12",
    });
  });

  test("a step without a status check must not answer 400 or more", () => {
    const ok = evaluateChecks([], { status: 200, elapsedMs: 3, body: {} });
    assert.ok(ok.every((item) => item.ok));
    const bad = evaluateChecks([], { status: 404, elapsedMs: 3, body: {} });
    assert.strictEqual(bad[0].ok, false);
  });

  test("each check reports its own result", () => {
    const results = evaluateChecks(
      [
        { kind: "status", equals: 201 },
        { kind: "under", ms: 10 },
        { kind: "exists", path: "id" },
        { kind: "equals", path: "state", value: "paid" },
      ],
      { status: 201, elapsedMs: 12, body: { id: "x", state: "open" } },
    );
    assert.deepStrictEqual(
      results.map((item) => item.ok),
      [true, false, true, false],
    );
    assert.match(results[3].detail, /got "open"/);
  });
});

suite("API diff", () => {
  test("a removed operation and a new required value are breaking", () => {
    const before = [shape({ name: "Orders.list" }), shape({ name: "Orders.get", path: "/orders/{id}", pathParams: ["id"] })];
    const after = [shape({ name: "Orders.list", requiredQuery: ["tenant"] })];
    const changes = diffApi(before, after);
    const removed = changes.find((item) => item.name === "Orders.get");
    const changed = changes.find((item) => item.name === "Orders.list");
    assert.strictEqual(removed?.kind, "removed");
    assert.strictEqual(removed?.breaking, true);
    assert.strictEqual(changed?.breaking, true);
    assert.deepStrictEqual(changed?.details, ["new required value tenant"]);
  });

  test("a new operation and a new optional value are not breaking", () => {
    const changes = diffApi(
      [shape({ name: "Orders.list" })],
      [shape({ name: "Orders.list", optionalQuery: ["limit"] }), shape({ name: "Orders.add", method: "POST" })],
    );
    assert.deepStrictEqual(
      changes.map((item) => [item.name, item.kind, item.breaking]),
      [
        ["Orders.add", "added", false],
        ["Orders.list", "changed", false],
      ],
    );
  });

  test("an operation that stops being public is breaking; a new MCP exposure is not", () => {
    const changes = diffApi(
      [shape({ name: "Orders.list" })],
      [shape({ name: "Orders.list", access: "permission orders:read", mcp: true })],
    );
    assert.strictEqual(changes[0].breaking, true);
    assert.ok(changes[0].details.includes("access public -> permission orders:read"));
    assert.ok(changes[0].details.includes("now exposed to MCP"));
  });

  test("breaking changes come first", () => {
    const changes = diffApi(
      [shape({ name: "A.one" }), shape({ name: "B.two" })],
      [shape({ name: "A.one", optionalQuery: ["x"] }), shape({ name: "B.two", path: "/moved" })],
    );
    assert.deepStrictEqual(changes.map((item) => item.name), ["B.two", "A.one"]);
  });

  test("shapeOf reads an operation of explain", () => {
    const operation: OperationInfo = {
      name: "Orders.get",
      unit: "Orders",
      method: "GET",
      path: "/orders/{id}",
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
      params: { path: ["id"], query: [{ name: "tenant", optional: true }], body: false },
    };
    assert.deepStrictEqual(shapeOf(operation), {
      name: "Orders.get",
      method: "GET",
      path: "/orders/{id}",
      access: "public",
      streams: false,
      mcp: true,
      pathParams: ["id"],
      requiredQuery: [],
      optionalQuery: ["tenant"],
      body: false,
    });
  });
});

function record(overrides: Partial<PulseRecord>): PulseRecord {
  return {
    session: "0".repeat(32),
    id: 1,
    sequence: 1,
    route: "/orders",
    status: 200,
    outcome: "completed",
    duration_ns: 12_000_000,
    tenant: null,
    spans: [],
    events: [],
    ...overrides,
  };
}

suite("Pulse records", () => {
  const sample = record({
    spans: [
      { id: 1, parent: null, kind: "endpoint", start_ns: 0, duration_ns: 10_000_000 },
      { id: 2, parent: 1, kind: "database", start_ns: 1_000_000, duration_ns: 4_000_000 },
      { id: 3, parent: 1, kind: "database", start_ns: 6_000_000, duration_ns: 1_000_000 },
      { id: 4, parent: null, kind: "job", start_ns: 11_000_000, duration_ns: 2_000_000 },
      { id: 5, parent: 1, kind: "event", start_ns: 7_000_000, duration_ns: 500_000 },
    ],
    events: [{ parent: 2, kind: "slow_query", at_ns: 2_000_000 }],
  });

  test("timing adds the time of each kind, largest first", () => {
    const rows = timingRows(sample);
    assert.deepStrictEqual(
      rows.map((row) => [row.kind, row.count]),
      [
        ["endpoint", 1],
        ["database", 2],
        ["job", 1],
        ["event", 1],
      ],
    );
    assert.strictEqual(rows[1].ms, 5);
  });

  test("SQL lists the database spans and the slow queries in time order", () => {
    const rows = sqlRows(sample);
    assert.deepStrictEqual(rows.map((row) => [row.slow, row.startMs]), [
      [false, 1],
      [true, 2],
      [false, 6],
    ]);
  });

  test("events and the trace keep their nesting and time order", () => {
    assert.deepStrictEqual(eventRows(sample).map((row) => row.kind), ["event"]);
    assert.deepStrictEqual(traceRows(sample).map((row) => [row.kind, row.depth]), [
      ["endpoint", 0],
      ["database", 1],
      ["database", 1],
      ["event", 1],
      ["job", 0],
    ]);
  });

  test("a cycle in the parents does not hang the trace", () => {
    const loop = record({
      spans: [
        { id: 1, parent: 2, kind: "endpoint", start_ns: 0, duration_ns: 1 },
        { id: 2, parent: 1, kind: "database", start_ns: 0, duration_ns: 1 },
      ],
    });
    assert.ok(traceRows(loop).every((row) => row.depth <= 64));
  });

  test("the newest record of the route is picked", () => {
    const records = [
      record({ id: 1, sequence: 1, route: "/orders" }),
      record({ id: 2, sequence: 3, route: "/orders" }),
      record({ id: 3, sequence: 2, route: "/health" }),
    ];
    assert.strictEqual(pickRecord(records, "/orders")?.id, 2);
    assert.strictEqual(pickRecord(records, "/missing"), undefined);
  });

  test("parsePulse reads a plain array and refuses anything else", () => {
    assert.strictEqual(parsePulse("[]").length, 0);
    assert.throws(() => parsePulse("{}"), /list of records/);
    assert.throws(() => parsePulse("not json"), /did not print JSON/);
  });
});

suite("server-sent events", () => {
  test("reads named and unnamed events, and joins data lines", () => {
    const events = parseSse(": keep-alive\n\nevent: order\ndata: {\"id\":1}\n\ndata: line one\ndata: line two\n\n");
    assert.deepStrictEqual(events, [
      { event: "order", data: '{"id":1}' },
      { event: "message", data: "line one\nline two" },
    ]);
  });

  test("an event that is not closed by a blank line is still read", () => {
    assert.deepStrictEqual(parseSse("data: last"), [{ event: "message", data: "last" }]);
  });
});

suite("load test", () => {
  test("the load count goes to the CLI as --load", () => {
    const args = buildCallArgs({
      operation: "Orders.place",
      values: { item: "seeds" },
      body: "",
      url: "https://localhost:8443",
      timeoutSeconds: 10,
      load: 200,
    });
    assert.deepStrictEqual(args.slice(-2), ["--load", "200"]);
    assert.ok(args.includes("--json"));
  });

  test("the load summary is read and its version checked", () => {
    const result = parseLoad(
      JSON.stringify({ version: 1, operation: "Orders.place", load: { count: 3, errors: 0, p50_ms: 1, p95_ms: 2, max_ms: 2 } }),
    );
    assert.strictEqual(result.load.count, 3);
    assert.throws(() => parseLoad('{"version":9,"operation":"x","load":{}}'), /version 9/);
  });
});
