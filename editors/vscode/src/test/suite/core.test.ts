// Unit tests for the pure parts of the extension. They import nothing from "vscode",
// so they run with plain mocha: `npm run test:unit`.

import * as assert from "assert";
import { buildCallArgs, buildCheckArgs, buildExplainArgs, curlFor, isLocalUrl } from "../../core/args";
import { operationAt } from "../../core/locate";
import { parseCall, parseCheck, parseExplain, parseSource } from "../../core/parse";
import { parseRequest, requestFileName, serializeRequest } from "../../core/requests";
import { OperationInfo, SavedRequest } from "../../core/types";

const BASE = { url: "https://localhost:8443", timeoutSeconds: 10 };

function operation(name: string, file: string, line: number): OperationInfo {
  return {
    name,
    unit: name.split(".")[0],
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
    source: { file, line },
    params: { path: [], query: [], body: false },
  };
}

suite("call arguments", () => {
  test("builds the call with name=value pairs and JSON output", () => {
    const args = buildCallArgs({ ...BASE, operation: "Orders.place", values: { item: "seeds", qty: "12" }, body: "" });
    assert.deepStrictEqual(args, [
      "call", "Orders.place", "item=seeds", "qty=12",
      "--json", "--url", "https://localhost:8443", "--timeout", "10",
    ]);
  });

  test("leaves out empty values and passes the body in the = form", () => {
    const args = buildCallArgs({ ...BASE, operation: "Orders.place", values: { item: "" }, body: '{"a":1}' });
    assert.ok(!args.some((item) => item.startsWith("item=")));
    assert.ok(args.includes('--data={"a":1}'));
  });

  test("keeps a body that starts with a dash as one value", () => {
    const args = buildCallArgs({ ...BASE, operation: "Orders.place", values: {}, body: "-x" });
    assert.ok(args.includes("--data=-x"));
  });

  test("adds the CA file only when given", () => {
    assert.ok(!buildCallArgs({ ...BASE, operation: "A.b", values: {}, body: "" }).includes("--ca"));
    const args = buildCallArgs({ ...BASE, operation: "A.b", values: {}, body: "", ca: "/tmp/dev.pem" });
    assert.deepStrictEqual(args.slice(-2), ["--ca", "/tmp/dev.pem"]);
  });

  test("refuses an operation name that could add a flag", () => {
    assert.throws(() => buildCallArgs({ ...BASE, operation: "--token", values: {}, body: "" }));
    assert.throws(() => buildCallArgs({ ...BASE, operation: "Orders", values: {}, body: "" }));
  });

  test("refuses a parameter name with spaces or dashes", () => {
    assert.throws(() => buildCallArgs({ ...BASE, operation: "A.b", values: { "a b": "1" }, body: "" }));
    assert.throws(() => buildCallArgs({ ...BASE, operation: "A.b", values: { "--x": "1" }, body: "" }));
  });

  test("explain and check ask for JSON", () => {
    assert.deepStrictEqual(buildExplainArgs("app.py"), ["explain", "app.py", "--json"]);
    assert.deepStrictEqual(buildCheckArgs("app.py"), ["check", "app.py", "--json"]);
  });

  test("only localhost counts as this computer", () => {
    assert.strictEqual(isLocalUrl("https://localhost:8443"), true);
    assert.strictEqual(isLocalUrl("https://127.0.0.1:8443"), true);
    assert.strictEqual(isLocalUrl("https://shop.example.com"), false);
    assert.strictEqual(isLocalUrl("not a url"), false);
  });

  test("curl keeps path placeholders for the user to fill in", () => {
    const text = curlFor("POST", "https://localhost:8443/", "/orders/{id}", true);
    assert.ok(text.includes("'https://localhost:8443/orders/{id}'"));
    assert.ok(text.includes("--globoff"), "curl would read {id} as a URL pattern");
    assert.ok(text.includes("--data-raw '{}'"));
  });
});

suite("CLI JSON", () => {
  test("parses a source as file and line, also for a Windows path", () => {
    assert.deepStrictEqual(parseSource("app.py:12"), { file: "app.py", line: 12 });
    assert.deepStrictEqual(parseSource("C:\\proj\\app.py:7"), { file: "C:\\proj\\app.py", line: 7 });
    assert.strictEqual(parseSource(null), null);
    assert.strictEqual(parseSource(""), null);
    assert.strictEqual(parseSource("app.py:abc"), null);
    assert.strictEqual(parseSource("app.py:0"), null);
  });

  test("reads the app from explain --json", () => {
    const text = JSON.stringify({
      version: 1,
      units: [{ name: "Orders", source: "app.py:5" }],
      operations: [{ name: "Orders.place", unit: "Orders", method: "POST", path: "/orders", source: "app.py:9" }],
    });
    const info = parseExplain(text);
    assert.deepStrictEqual(info.units[0].source, { file: "app.py", line: 5 });
    assert.deepStrictEqual(info.operations[0].source, { file: "app.py", line: 9 });
    assert.strictEqual(info.operations[0].method, "POST");
  });

  test("refuses a newer or unversioned format", () => {
    assert.throws(() => parseExplain(JSON.stringify({ version: 2, units: [], operations: [] })), /version 2/);
    assert.throws(() => parseExplain(JSON.stringify({ units: [], operations: [] })), /no version/);
  });

  test("says when the CLI printed no JSON", () => {
    assert.throws(() => parseCheck("error: boom"), /did not print JSON/);
  });

  test("reads check and call reports", () => {
    const report = parseCheck(JSON.stringify({ version: 1, ok: false, findings: [{ file: "app.py", line: 3, message: "m", level: "error" }] }));
    assert.strictEqual(report.findings[0].line, 3);
    const answer = parseCall(JSON.stringify({ version: 1, operation: "A.b", status: 201, elapsed_ms: 12.4, body: { id: 481 } }));
    assert.strictEqual(answer.status, 201);
    assert.deepStrictEqual(answer.body, { id: 481 });
  });
});

suite("saved requests", () => {
  const request: SavedRequest = {
    version: 1,
    operation: "Orders.place",
    values: { item: "seeds" },
    body: '{"qty":12}',
    identity: "ana",
    transport: "http3",
  };

  test("accepts only plain file names", () => {
    assert.strictEqual(requestFileName("place-order_1"), "place-order_1.json");
    assert.throws(() => requestFileName("../secrets"));
    assert.throws(() => requestFileName(".hidden"));
    assert.throws(() => requestFileName("a/b"));
  });

  test("round-trips without a token", () => {
    const text = serializeRequest({ ...request, token: "secret-value" } as SavedRequest);
    assert.ok(!text.includes("secret-value"));
    assert.ok(!text.includes("token"));
    assert.deepStrictEqual(parseRequest(text), request);
  });

  test("refuses a file that is not a version 1 request", () => {
    assert.throws(() => parseRequest(JSON.stringify({ version: 2, operation: "A.b" })));
    assert.throws(() => parseRequest(JSON.stringify({ version: 1 })));
  });
});

suite("finding the operation of a line", () => {
  const operations = [
    operation("Orders.recent", "app.py", 20),
    operation("Orders.place", "app.py", 30),
    operation("Payments.charge", "pay.py", 4),
  ];

  test("the top decorator line of a method finds that method", () => {
    assert.strictEqual(operationAt(operations, "/proj", "/proj/app.py", 30)?.name, "Orders.place");
  });

  test("the def line, a few lines below the decorators, finds the method", () => {
    assert.strictEqual(operationAt(operations, "/proj", "/proj/app.py", 33)?.name, "Orders.place");
  });

  test("the first line of the earlier method finds that method", () => {
    assert.strictEqual(operationAt(operations, "/proj", "/proj/app.py", 20)?.name, "Orders.recent");
  });

  test("a line between two methods, out of reach of both, finds nothing", () => {
    assert.strictEqual(operationAt(operations, "/proj", "/proj/app.py", 26), undefined);
  });

  test("a line well below a method's decorators finds nothing", () => {
    assert.strictEqual(operationAt(operations, "/proj", "/proj/app.py", 35), undefined);
  });

  test("only the file of the operation counts", () => {
    assert.strictEqual(operationAt(operations, "/proj", "/proj/other.py", 4), undefined);
    assert.strictEqual(operationAt(operations, "/proj", "/proj/pay.py", 4)?.name, "Payments.charge");
  });
});
