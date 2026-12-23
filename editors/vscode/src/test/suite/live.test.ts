// Unit tests for the live parts of Studio: logs, the server state, the live strip, search everywhere,
// the setup card, and the processes the extension owns. No "vscode" import, so plain mocha runs them.

import * as assert from "assert";
import {
  LevelReader,
  LineSplitter,
  LogBuffer,
  LogLine,
  MAX_LINE_CHARS,
  compileSearch,
  highlight,
  inScope,
  keep,
  linesAsText,
  requestLine,
  stripAnsi,
} from "../../core/logs";
import { ServerState, canAddPulse, exited, readLine, readProjectFacts, runArguments, stoppedState, urlMismatch } from "../../core/devserver";
import { MetricsWindow, PulseFrame, parseFrame, percentile } from "../../core/metrics";
import { matchWord, moveSelection, rankPalette, PaletteItem } from "../../core/palette";
import { isWslPath, setupCard, SetupInput } from "../../core/setup";
import { modelsOf } from "../../core/openapi";
import { groupByUnit } from "../../core/explorer";
import { OwnedProcess, PulseFollower } from "../../core/process";
import { PulseRecord } from "../../core/types";

function record(overrides: Partial<PulseRecord> = {}): PulseRecord {
  return {
    session: "a".repeat(32),
    id: 1,
    sequence: 1,
    route: "/items/{id}",
    status: 200,
    outcome: "completed",
    duration_ns: 2_500_000,
    tenant: null,
    spans: [],
    events: [],
    ...overrides,
  };
}

const OWNERS = [
  { name: "Items.one", unit: "Items", method: "GET", path: "/items/{id}" },
  { name: "Items.change", unit: "Items", method: "PATCH", path: "/items/{id}" },
  { name: "Items.page", unit: "Items", method: "GET", path: "/items" },
  { name: "Hello.greet", unit: "Hello", method: "GET", path: "/hello" },
];

function line(overrides: Partial<LogLine> = {}): LogLine {
  return { seq: 1, at: 0, level: "info", source: "server", text: "hello", ...overrides };
}

suite("live logs", () => {
  test("lines split across chunks and \\r\\n come out whole, without colors", () => {
    const splitter = new LineSplitter();
    assert.deepStrictEqual(splitter.push("ready  https://local"), []);
    assert.deepStrictEqual(splitter.push("host:8443 in 0.5 s\r"), []);
    assert.deepStrictEqual(splitter.push("\n\x1b[31merror:\x1b[0m bad\nlast"), ["ready  https://localhost:8443 in 0.5 s", "error: bad"]);
    assert.deepStrictEqual(splitter.flush(), ["last"]);
    assert.deepStrictEqual(splitter.flush(), []);
  });

  test("a progress bar keeps what it wrote last, and a huge line is cut", () => {
    const splitter = new LineSplitter();
    assert.deepStrictEqual(splitter.push("10%\r50%\r100%\n"), ["100%"]);
    const [long] = splitter.push(`${"x".repeat(MAX_LINE_CHARS + 50)}\n`);
    assert.ok(long.length < MAX_LINE_CHARS + 20 && long.endsWith("…(cut)"));
    assert.strictEqual(stripAnsi("\x1b]0;title\x07plain"), "plain");
  });

  test("levels: tracebacks are errors to their last line, stderr without a mark is a warning", () => {
    const reader = new LevelReader();
    const levels = [
      ["ready  https://localhost:8443 in 0.4 s", "stdout"],
      ["Traceback (most recent call last):", "stderr"],
      ['  File "features/items/unit.py", line 3, in <module>', "stderr"],
      ["    raise ValueError('x')", "stderr"],
      ["ValueError: x", "stderr"],
      ["something on stderr", "stderr"],
      ["WARNING: slow", "stdout"],
      ["error: no such folder", "stderr"],
      ["DEBUG: detail", "stdout"],
      ["INFO: hello", "stderr"],
    ].map(([text, stream]) => reader.level(text, stream as "stdout" | "stderr"));
    assert.deepStrictEqual(levels, ["info", "error", "error", "error", "error", "warn", "warn", "error", "debug", "info"]);
  });

  test("a request line names the method only when one operation has the route", () => {
    const one = requestLine(record({ route: "/hello", status: 200 }), OWNERS);
    assert.strictEqual(one.text, "200 GET /hello  2.50 ms");
    assert.strictEqual(one.operation, "Hello.greet");
    assert.strictEqual(one.unit, "Hello");
    assert.strictEqual(one.level, "info");
    assert.strictEqual(one.ref, `${"a".repeat(32)}:1:1`);
    const two = requestLine(record({ status: 404 }), OWNERS);
    assert.strictEqual(two.method, undefined);
    assert.strictEqual(two.operation, undefined);
    assert.strictEqual(two.unit, "Items"); // both are Items
    assert.strictEqual(two.level, "warn");
    assert.ok(two.text.startsWith("404 GET|PATCH /items/{id}"));
    assert.strictEqual(requestLine(record({ status: 500 }), OWNERS).level, "error");
    const failed = requestLine(record({ status: null, outcome: "deadline", route: null }), OWNERS);
    assert.strictEqual(failed.level, "error");
    assert.ok(failed.text.startsWith("--- (no route)") && failed.text.endsWith("deadline"));
  });

  test("the buffer keeps the newest lines and numbers them", () => {
    const buffer = new LogBuffer(100);
    for (let index = 0; index < 6000; index++) {
      buffer.add({ at: index, level: "info", source: "server", text: `line ${index}` });
    }
    const lines = buffer.all();
    assert.strictEqual(lines.length, 100);
    assert.strictEqual(buffer.size, 100);
    assert.strictEqual(lines[99].text, "line 5999");
    assert.strictEqual(lines[99].seq, 6000);
    assert.strictEqual(lines[0].text, "line 5900");
    buffer.take(lines.slice(0, 50));
    assert.strictEqual(buffer.all().length, 100);
    buffer.clear();
    assert.strictEqual(buffer.size, 0);
  });

  test("search: plain text ignores case, a regular expression works, a bad one says why", () => {
    assert.deepStrictEqual(compileSearch("ERR", false).ranges("error and err"), [[0, 3], [10, 13]]);
    assert.deepStrictEqual(compileSearch("\\d{3}", true).ranges("got 404 then 500"), [[4, 7], [13, 16]]);
    const bad = compileSearch("(", true);
    assert.strictEqual(bad.ok, false);
    assert.ok(bad.problem !== "");
    assert.deepStrictEqual(bad.ranges("((("), []);
    // An expression that matches the empty text must not loop.
    assert.deepStrictEqual(compileSearch("x*", true).ranges("abxxc"), [[2, 4]]);
    assert.deepStrictEqual(compileSearch("", false).ranges("abc"), []);
  });

  test("filter by level, by unit or route, and by text", () => {
    const request = line({ source: "request", level: "warn", text: "404 GET /items/{id}", unit: "Items", route: "/items/{id}" });
    const server = line({ text: 'File "features/hello/unit.py"' });
    const all = { levels: ["error", "warn", "info", "debug"] as LogLine["level"][], scope: "", search: "", regex: false };
    const search = compileSearch("", false);
    assert.ok(keep(request, all, search) && keep(server, all, search));
    assert.ok(!keep(request, { ...all, levels: ["error"] }, search));
    assert.ok(inScope(request, "Items") && inScope(request, "/items/{id}") && !inScope(request, "Hello"));
    assert.ok(inScope(server, "hello"), "a server line names the unit");
    const found = compileSearch("get", false);
    assert.ok(keep(request, { ...all, search: "get" }, found));
    assert.ok(!keep(server, { ...all, search: "get" }, found));
    assert.ok(!keep(server, { ...all, search: "(", regex: true }, compileSearch("(", true)));
  });

  test("highlight cuts the text at the matches", () => {
    assert.deepStrictEqual(highlight("a404b", [[1, 4]]), [
      { text: "a", hit: false },
      { text: "404", hit: true },
      { text: "b", hit: false },
    ]);
    assert.deepStrictEqual(highlight("abc", []), [{ text: "abc", hit: false }]);
    assert.deepStrictEqual(highlight("abc", [[0, 3], [1, 2]]), [{ text: "abc", hit: true }]);
    assert.ok(linesAsText([line({ at: Date.UTC(2026, 0, 1, 10, 0, 0, 5), level: "error", text: "boom" })]).endsWith("ERROR boom"));
  });
});

suite("server state", () => {
  test("vector dev output moves the state along", () => {
    let state: ServerState = { ...stoppedState(), phase: "starting", owned: true };
    state = readLine(state, "ready  https://localhost:8443 in 0.52 s", 10);
    assert.strictEqual(state.phase, "running");
    assert.strictEqual(state.url, "https://localhost:8443");
    assert.strictEqual(state.detail, "Ready in 0.52 s");
    state = readLine(state, "change features/items/unit.py");
    assert.strictEqual(state.phase, "reloading");
    state = readLine(state, "Nothing is running. Waiting for a change");
    assert.strictEqual(state.phase, "failed");
    state = readLine(state, "The version before this one is still running");
    assert.strictEqual(state.phase, "running");
    const same = readLine(state, "some app output");
    assert.strictEqual(same, state);
    assert.strictEqual(readLine(stoppedState(), "listening on https://0.0.0.0:9000").url, "https://0.0.0.0:9000");
  });

  test("the end of the process: asked to stop, clean exit, or a crash", () => {
    const running = { ...stoppedState(), phase: "running" as const, owned: true, pid: 5 };
    assert.strictEqual(exited({ ...running, detail: "Stopping…" }, null, "SIGTERM").phase, "stopped");
    assert.strictEqual(exited(running, 0, null).phase, "stopped");
    const crash = exited(running, 1, null);
    assert.strictEqual(crash.phase, "failed");
    assert.strictEqual(crash.detail, "The server exited with code 1.");
    assert.strictEqual(crash.pid, null);
    assert.strictEqual(crash.owned, false);
  });

  test("Run uses vector dev, and vector run --flavor dev on Windows", () => {
    assert.deepStrictEqual(runArguments("linux", "app.py").args, ["dev", "app.py"]);
    assert.deepStrictEqual(runArguments("win32", "app.py").args, ["run", "app.py", "--flavor", "dev"]);
    assert.strictEqual(runArguments("win32", "app.py").reloads, false);
  });

  test("a different address from Studio's setting is pointed out", () => {
    const state = { ...stoppedState(), url: "https://localhost:9443" };
    assert.ok(urlMismatch(state, "https://localhost:8443").includes("9443"));
    assert.strictEqual(urlMismatch({ ...state, url: "https://127.0.0.1:8443" }, "https://localhost:8443/"), "");
    assert.strictEqual(urlMismatch(stoppedState(), "https://localhost:8443"), "");
  });

  test("vector.toml facts: name, port, TCP, and Pulse of the dev flavor", () => {
    const facts = readProjectFacts('[app]\nname = "shop"  # the name\n\n[server]\nport = 8443\nhttp_tcp = true\n\n[flavors.release.pulse]\nenabled = true\n');
    assert.deepStrictEqual(facts, { name: "shop", port: 8443, httpTcp: true, pulse: "off", sampleEvery: null });
    const dev = readProjectFacts("[flavors.dev.pulse]\nenabled = true\nsample_every = 1\n\n[pulse]\nenabled = false\n");
    assert.strictEqual(dev.pulse, "on", "the dev flavor wins over the base");
    assert.strictEqual(dev.sampleEvery, 1);
    assert.ok(canAddPulse('[app]\nname = "x"\n'));
    assert.ok(!canAddPulse("[pulse]\nenabled = false\n"));
    assert.ok(!canAddPulse("[flavors.dev.pulse]\n"));
  });
});

suite("live strip", () => {
  const frame = (overrides: Partial<PulseFrame>): PulseFrame => ({ version: 1, live: [], records: [], notice: "", ...overrides });
  const worker = (served: number, rate: number) => ({ session: "a".repeat(32), requests_per_second: rate, served, in_flight: 2 });

  test("reads only version 1 frames", () => {
    assert.strictEqual(parseFrame("not json"), undefined);
    assert.strictEqual(parseFrame('{"version":2,"live":[],"records":[]}'), undefined);
    assert.deepStrictEqual(parseFrame('{"version":1,"live":[],"records":[]}'), frame({}));
  });

  test("rate from the workers, errors over the served requests, p99 when records cover them", () => {
    const window = new MetricsWindow();
    window.add(frame({ live: [worker(100, 0)] }), 0);
    const records = Array.from({ length: 10 }, (_, index) => record({ sequence: index, duration_ns: (index + 1) * 1e6, status: index === 9 ? 500 : 200 }));
    window.add(frame({ live: [worker(110, 10)], records }), 1000);
    const strip = window.strip();
    assert.strictEqual(strip.rps, 10);
    assert.strictEqual(strip.served, 10);
    assert.strictEqual(strip.errors, 1);
    assert.strictEqual(strip.errorRate, 0.1);
    assert.strictEqual(strip.p99Ms, 10);
    assert.strictEqual(strip.inFlight, 2);
    assert.deepStrictEqual(strip.rates, [0, 10]);
  });

  test("no p99 when Pulse keeps only some requests", () => {
    const window = new MetricsWindow();
    window.add(frame({ live: [worker(0, 0)] }), 0);
    window.add(frame({ live: [worker(1000, 100)], records: [record({ status: 503 })] }), 1000);
    const strip = window.strip();
    assert.strictEqual(strip.p99Ms, null);
    assert.ok(strip.p99Note.includes("sample_every = 1"));
    assert.strictEqual(strip.errorRate, 0.001);
  });

  test("old records leave the window, a busy frame changes nothing, no workers clears the rate", () => {
    const window = new MetricsWindow();
    window.add(frame({ live: [worker(0, 1)], records: [record()] }), 0);
    window.add(frame({ notice: "busy" }), 1000);
    assert.strictEqual(window.strip().workers, 1);
    window.add(frame({ live: [worker(5, 1)] }), 61_001);
    assert.strictEqual(window.strip().p99Note, "No requests in the last minute.");
    window.add(frame({}), 62_000);
    assert.strictEqual(window.strip().rps, null);
    assert.deepStrictEqual(window.strip().rates, []);
    assert.strictEqual(percentile([], 0.99), null);
    assert.strictEqual(percentile([5, 1, 3], 0.5), 3);
  });

  test("a reload's new worker starts from 0 and the old one's requests stay counted", () => {
    const window = new MetricsWindow();
    const at = (session: string, served: number) => ({ session, requests_per_second: 1, served, in_flight: 0 });
    window.add(frame({ live: [at("old", 1000)] }), 0);
    window.add(frame({ live: [at("old", 1100)], records: [record({ status: 500 })] }), 1000);
    // Saved: the old worker is gone, the new one has served 2 so far.
    window.add(frame({ live: [at("new", 2)] }), 2000);
    const strip = window.strip();
    assert.strictEqual(strip.served, 102, "100 by the old worker, 2 by the new one from 0");
    assert.strictEqual(strip.errorRate, 1 / 102);
    // A worker already running when the feed began counts from its first sample, not from 0.
    const late = new MetricsWindow();
    late.add(frame({ live: [at("w", 5000)] }), 0);
    late.add(frame({ live: [at("w", 5010)] }), 1000);
    assert.strictEqual(late.strip().served, 10);
  });

  test("a stop or a missed heartbeat does not make old requests look new", () => {
    const at = (session: string, served: number) => ({ session, requests_per_second: 1, served, in_flight: 0 });
    // Restart: an empty frame between the old worker and the new one keeps the old worker's count.
    const restart = new MetricsWindow();
    restart.add(frame({ live: [at("old", 1000)] }), 0);
    restart.add(frame({ live: [at("old", 1100)], records: [record({ status: 500 })] }), 1000);
    restart.add(frame({}), 2000);
    restart.add(frame({ live: [at("new", 1)] }), 3000);
    assert.strictEqual(restart.strip().served, 101);
    // A worker that misses one heartbeat comes back with its old count, not as a new worker from 0.
    const gap = new MetricsWindow();
    gap.add(frame({ live: [at("w", 5000)] }), 0);
    gap.add(frame({ live: [at("v", 1)] }), 1000); // w skipped this heartbeat
    gap.add(frame({ live: [at("w", 5010), at("v", 2)] }), 2000);
    assert.strictEqual(gap.strip().served, 12, "10 by w, 2 by v");
  });

  test("the feed's notice about missed records explains a missing p99", () => {
    const window = new MetricsWindow();
    window.add(frame({ live: [worker(0, 0)] }), 0);
    const notice = "Some Pulse records were missed: more came than the store keeps ([pulse] retention).";
    window.add(frame({ live: [worker(20000, 20000)], records: [record()], notice }), 1000);
    assert.ok(window.strip().p99Note.includes("missed"));
    window.add(frame({ live: [worker(20100, 100)] }), 2000); // the next frame has no notice
    assert.ok(window.strip().p99Note.includes("missed"), "it holds for the minute");
    window.add(frame({ live: [worker(20200, 100)], records: [record({ sequence: 9 })] }), 62_000);
    assert.ok(window.strip().p99Note.includes("sample_every"));
  });
});

suite("search everywhere", () => {
  const items: PaletteItem[] = [
    { kind: "action", id: "0", label: "Run the app", detail: "vector dev" },
    { kind: "route", id: "Orders.place", label: "POST /orders/place", detail: "Orders.place", keywords: "Orders python" },
    { kind: "route", id: "Orders.one", label: "GET /orders/{id}", detail: "Orders.one", keywords: "Orders rust" },
    { kind: "unit", id: "Orders", label: "Orders", detail: "2 route(s)" },
    { kind: "model", id: "Order", label: "Order", detail: "used by Orders.place" },
    { kind: "log", id: "7", label: "error: cannot place the order", detail: "error" },
  ];

  test("a whole word beats letters in order, and the start of a word counts", () => {
    const exact = matchWord("Orders.place", "place");
    const loose = matchWord("Orders.place", "ordpl");
    assert.ok(exact && loose && exact.score > loose.score);
    assert.deepStrictEqual(loose?.ranges, [[0, 3], [7, 9]]);
    assert.strictEqual(matchWord("abc", "z"), undefined);
  });

  test("ranks the app's things before log lines, every word must match", () => {
    const hits = rankPalette(items, "order");
    assert.strictEqual(hits[0].item.kind, "model", "the exact name first");
    assert.strictEqual(hits[hits.length - 1].item.kind, "log");
    assert.deepStrictEqual(rankPalette(items, "orders rust").map((hit) => hit.item.id), ["Orders.one"]);
    assert.deepStrictEqual(rankPalette(items, "zzz"), []);
  });

  test("nothing typed lists actions and routes; > keeps only actions", () => {
    assert.deepStrictEqual(rankPalette(items, "").map((hit) => hit.item.kind), ["action", "route", "route"]);
    assert.deepStrictEqual(rankPalette(items, "> run").map((hit) => hit.item.id), ["0"]);
    assert.deepStrictEqual(rankPalette(items, ">").map((hit) => hit.item.kind), ["action"]);
  });

  test("arrow keys wrap around", () => {
    assert.strictEqual(moveSelection(0, -1, 3), 2);
    assert.strictEqual(moveSelection(2, 1, 3), 0);
    assert.strictEqual(moveSelection(0, 1, 0), -1);
  });

  test("models come from the OpenAPI components, with the routes that use them", () => {
    const doc = {
      paths: {
        "/orders": { post: { requestBody: { content: { "application/json": { schema: { $ref: "#/components/schemas/Order" } } } } } },
        "/health": { get: {} },
      },
      components: {
        schemas: {
          Order: { properties: { items: { type: "array", items: { $ref: "#/components/schemas/Item" } } } },
          Item: { properties: { name: { type: "string" } } },
          Unused: {},
        },
      },
    };
    assert.deepStrictEqual(modelsOf(doc), [
      { name: "Item", routes: ["POST /orders"] },
      { name: "Order", routes: ["POST /orders"] },
      { name: "Unused", routes: [] },
    ]);
    assert.deepStrictEqual(modelsOf({}), []);
  });

  test("the route filter also matches the models a route uses", () => {
    const route = { name: "Orders.place", unit: "Orders", method: "POST", path: "/orders", access: "public", streams: false, mcp: true, rust: false, tags: "Order Item" };
    assert.strictEqual(groupByUnit([route], "item").length, 1);
    assert.strictEqual(groupByUnit([{ ...route, tags: "" }], "item").length, 0);
  });
});

suite("setup card", () => {
  const base: SetupInput = {
    platform: "linux",
    remoteName: undefined,
    distro: "",
    root: "/home/me/shop",
    cli: "vector",
    cliSetting: "",
    venv: { dir: false, windowsCli: false, linuxCli: false },
    pyproject: false,
    problem: undefined,
    problemText: "",
  };

  test("all well: no card", () => {
    assert.strictEqual(setupCard(base).kind, "ok");
    assert.strictEqual(setupCard({ ...base, root: undefined }).kind, "no-project");
  });

  test("the CLI is missing: pick it, create .venv, or open the settings", () => {
    const card = setupCard({ ...base, problem: "cli-missing", pyproject: true });
    assert.strictEqual(card.kind, "cli-missing");
    assert.deepStrictEqual(card.actions, ["pickCli", "createVenv", "openSettings"]);
    assert.ok(card.hint.includes("wheel") && !card.hint.includes("uv sync"), "Vector2API is not on PyPI");
    assert.ok(setupCard({ ...base, problem: "cli-missing", cliSetting: "/opt/vector" }).detail.includes("/opt/vector"));
    assert.ok(setupCard({ ...base, problem: "cli-missing", venv: { dir: true, windowsCli: false, linuxCli: false } }).detail.includes("has a .venv"));
  });

  test("a WSL project opened on Windows asks to reopen in WSL", () => {
    assert.ok(isWslPath("\\\\wsl.localhost\\archlinux\\home\\me\\shop"));
    assert.ok(isWslPath("\\\\wsl$\\Ubuntu\\home"));
    assert.ok(!isWslPath("C:\\work\\shop"));
    const fromWsl = setupCard({ ...base, platform: "win32", root: "\\\\wsl.localhost\\archlinux\\home\\me\\shop", problem: "cli-missing" });
    assert.strictEqual(fromWsl.kind, "wsl-needed");
    assert.strictEqual(fromWsl.actions[0], "reopenWsl");
    assert.strictEqual(fromWsl.where, "Windows");
    const linuxVenv = setupCard({ ...base, platform: "win32", root: "C:\\shop", venv: { dir: true, windowsCli: false, linuxCli: true }, problem: "cli-missing" });
    assert.strictEqual(linuxVenv.kind, "wsl-needed");
    // A cliPath that works (the card's own advice) clears the card, even for a folder inside WSL.
    const working = setupCard({ ...base, platform: "win32", root: "\\\\wsl.localhost\\archlinux\\shop", cliSetting: "C:\\tools\\vector.exe", problem: undefined });
    assert.strictEqual(working.kind, "ok");
  });

  test("inside a WSL remote it is Linux, and says which distro", () => {
    const card = setupCard({ ...base, remoteName: "wsl", distro: "archlinux", problem: "cli-missing" });
    assert.strictEqual(card.kind, "cli-missing");
    assert.strictEqual(card.where, "WSL (archlinux)");
    assert.ok(card.detail.includes(".venv/bin/vector"));
  });

  test("the app did not load: reload or show the output", () => {
    const card = setupCard({ ...base, problem: "load", problemText: "SyntaxError in app.py" });
    assert.strictEqual(card.kind, "load-failed");
    assert.strictEqual(card.detail, "SyntaxError in app.py");
  });
});

suite("owned processes", () => {
  const node = process.execPath;

  test("the server's lines come in order from both streams, then its exit", async function () {
    this.timeout(10_000);
    const lines: string[] = [];
    const exit = await new Promise<number | null>((resolve) => {
      const owned = new OwnedProcess(
        (text, stream) => lines.push(`${stream}:${text}`),
        (code) => resolve(code),
      );
      owned.start({
        bin: node,
        args: ["-e", "process.stdout.write('ready  https://local'); setTimeout(() => { process.stdout.write('host:1\\nné\\n'); console.error('oops'); process.stdout.write('tail'); process.exit(3); }, 50)"],
        cwd: process.cwd(),
      });
      assert.ok(owned.running);
    });
    assert.strictEqual(exit, 3);
    assert.deepStrictEqual(lines.filter((item) => item.startsWith("stdout:")), ["stdout:ready  https://localhost:1", "stdout:né", "stdout:tail"]);
    assert.ok(lines.includes("stderr:oops"));
  });

  test("stop asks first, then kills a program that does not stop", async function () {
    this.timeout(10_000);
    let ended = false;
    const owned = new OwnedProcess(() => undefined, () => (ended = true), 300);
    owned.start({ bin: node, args: ["-e", "process.on('SIGTERM', () => {}); setInterval(() => {}, 1000); console.log('up')"], cwd: process.cwd() });
    await new Promise((resolve) => setTimeout(resolve, 300));
    const began = Date.now();
    await owned.stop();
    assert.ok(ended);
    assert.ok(!owned.running);
    // Windows has no SIGTERM: the first kill already ends it.
    if (process.platform !== "win32") {
      assert.ok(Date.now() - began >= 250, "it waited for the grace time");
    }
  });

  test("a missing program says so instead of throwing", async () => {
    const error = await new Promise<string>((resolve) => {
      const owned = new OwnedProcess(() => undefined, (_code, _signal, text) => resolve(text));
      owned.start({ bin: "/no/such/vector", args: [], cwd: process.cwd() });
    });
    assert.ok(error.includes("Cannot run /no/such/vector"));
  });

  test("the Pulse feed reads frames, and tells when the CLI is too old", async function () {
    this.timeout(10_000);
    const frames: PulseFrame[] = [];
    const problems: string[] = [];
    const follower = new PulseFollower((frame) => frames.push(frame), (problem) => problems.push(problem), 50);
    follower.start({
      bin: node,
      args: ["-e", "console.log(JSON.stringify({version:1,live:[],records:[],notice:''})); console.log('junk'); setTimeout(() => {}, 5000)"],
      cwd: process.cwd(),
    });
    await new Promise((resolve) => setTimeout(resolve, 600));
    await follower.stop();
    assert.strictEqual(frames.length, 1);
    assert.strictEqual(problems.length, 0);

    const old = new PulseFollower(() => undefined, (problem) => problems.push(problem), 50);
    old.start({ bin: node, args: ["-e", "console.error('vector: error: unrecognized arguments: --follow'); process.exit(2)"], cwd: process.cwd() });
    await new Promise((resolve) => setTimeout(resolve, 600));
    assert.ok(!old.running);
    assert.strictEqual(problems.length, 1, "said once, not again and again");
    assert.ok(problems[0].includes("pulse --follow"));
  });

  test("the Pulse feed starts again on another CLI: after a missing one, and while it runs", async function () {
    this.timeout(10_000);
    const frames: PulseFrame[] = [];
    const problems: string[] = [];
    const follower = new PulseFollower((frame) => frames.push(frame), (problem) => problems.push(problem), 50);
    const emit = (notice: string) => ["-e", `console.log(JSON.stringify({version:1,live:[],records:[],notice:'${notice}'})); setTimeout(() => {}, 5000)`];
    follower.start({ bin: "/no/such/vector", args: ["pulse", "--follow"], cwd: process.cwd() });
    await new Promise((resolve) => setTimeout(resolve, 300));
    assert.ok(!follower.running);
    assert.strictEqual(problems.length, 1, "the missing CLI is said once and the feed gives up");
    // Pick vector CLI... then a project change: the feed runs on the new one.
    follower.start({ bin: node, args: emit("first"), cwd: process.cwd() });
    await new Promise((resolve) => setTimeout(resolve, 600));
    assert.deepStrictEqual(frames.map((frame) => frame.notice), ["first"]);
    // Another CLI while the feed runs: the old process stops and the new one starts, with no "stopped" problem.
    follower.start({ bin: node, args: emit("second"), cwd: process.cwd() });
    await new Promise((resolve) => setTimeout(resolve, 1500));
    assert.deepStrictEqual(frames.map((frame) => frame.notice), ["first", "second"]);
    assert.strictEqual(problems.length, 1);
    await follower.stop();
    assert.ok(!follower.running);
  });
});
