import * as crypto from "crypto";
import { execFile } from "child_process";
import * as fs from "fs";
import * as path from "path";
import * as vscode from "vscode";
import { RunResult, runCli } from "../cli";
import { buildCallArgs, buildExplainArgs, isLocalUrl, streamTarget } from "../core/args";
import { OperationChange, diffApi, shapeOf } from "../core/diff";
import { parseLoad, parseCall, parseExplain, parsePulse, ParseError } from "../core/parse";
import { parseRequest, requestFileName, serializeRequest } from "../core/requests";
import {
  Scenario,
  captureVariables,
  displayValue,
  evaluateChecks,
  fillBody,
  fillTemplate,
  formatCaptureLines,
  formatCheckLines,
  parseCaptureLines,
  parseCheckLines,
  parseScenario,
  serializeScenario,
  MAX_STEPS,
} from "../core/scenario";
import { freshRecord, recordKey } from "../core/pulse";
import { CallResult, AppInfo, PulseRecord, SavedRequest } from "../core/types";
import { appTarget, findProjectRoot } from "../project";
import { ProjectState } from "../state";
import { TOKEN_PREFIX } from "../commands";
import {
  HostMessage,
  LoadSummary,
  SavedDraft,
  StepDraft,
  StudioIdentity,
  StudioOperation,
  WebviewMessage,
} from "./protocol";
import { studioHtml } from "./html";
import { LiveStream } from "./live";

// Vector Studio: one webview panel. The host runs the CLI and owns tokens; the page
// only builds requests and shows answers.

const REQUESTS_DIR = path.join(".vector", "requests");
const SCENARIOS_DIR = path.join(".vector", "scenarios");
const SNAPSHOT_FILE = path.join(".vector", "api-snapshot.json");
const MAX_LOAD = 1000;
const REF = /^[A-Za-z0-9][A-Za-z0-9._/~^-]{0,199}$/;

interface Prepared {
  args: string[];
  env?: NodeJS.ProcessEnv;
  timeoutMs: number;
}

export class StudioPanel {
  private static current: StudioPanel | undefined;

  static open(context: vscode.ExtensionContext, state: ProjectState, operation?: string): void {
    if (!StudioPanel.current) {
      StudioPanel.current = new StudioPanel(context, state);
    }
    const studio = StudioPanel.current;
    studio.panel.reveal(vscode.ViewColumn.One);
    if (operation) {
      // Sent once the page says it is ready, so it arrives after the operations.
      studio.pendingOperation = operation;
      if (studio.pageReady) {
        studio.focusPending();
      }
    }
  }

  private readonly panel: vscode.WebviewPanel;
  private readonly disposables: vscode.Disposable[] = [];
  private pageReady = false;
  private pendingOperation: string | undefined;
  private running = false;
  private live: LiveStream | undefined;
  private readonly pulseBaseline = new Map<string, string | null>();

  private constructor(
    private readonly context: vscode.ExtensionContext,
    private readonly state: ProjectState,
  ) {
    this.panel = vscode.window.createWebviewPanel("vector2api.studio", "Vector Studio", vscode.ViewColumn.One, {
      enableScripts: true,
      retainContextWhenHidden: true,
      localResourceRoots: [
        vscode.Uri.joinPath(context.extensionUri, "out", "webview"),
        vscode.Uri.joinPath(context.extensionUri, "media"),
      ],
    });
    const webview = this.panel.webview;
    webview.html = studioHtml({
      cspSource: webview.cspSource,
      nonce: crypto.randomBytes(16).toString("base64"),
      scriptUri: webview.asWebviewUri(vscode.Uri.joinPath(context.extensionUri, "out", "webview", "studio.js")).toString(),
      styleUri: webview.asWebviewUri(vscode.Uri.joinPath(context.extensionUri, "media", "studio.css")).toString(),
    });
    this.disposables.push(
      webview.onDidReceiveMessage((message: unknown) => void this.handle(message)),
      state.onDidChange(() => void this.sendInit()),
      this.panel.onDidDispose(() => this.dispose()),
    );
  }

  private focusPending(): void {
    const name = this.pendingOperation;
    if (name === undefined) {
      return;
    }
    this.pendingOperation = undefined;
    this.post({ type: "draft", name: "", draft: { operation: name, values: {}, body: "", identity: null } });
  }

  private dispose(): void {
    StudioPanel.current = undefined;
    this.live?.stop("The Studio was closed.");
    while (this.disposables.length > 0) {
      this.disposables.pop()?.dispose();
    }
  }

  private post(message: HostMessage): void {
    void this.panel.webview.postMessage(message);
  }

  private async handle(raw: unknown): Promise<void> {
    const message = raw as WebviewMessage;
    switch (message?.type) {
      case "ready":
        this.pageReady = true;
        await this.sendInit();
        this.focusPending();
        return;
      case "send":
        if (!isDraft(message.draft)) {
          this.post({ type: "error", message: "The request is malformed. Nothing was sent." });
          return;
        }
        await this.send(message.draft, message.transport);
        return;
      case "save":
        await this.save(message.name, message.draft);
        return;
      case "list":
        this.sendSaved();
        return;
      case "load":
        await this.load(message.name);
        return;
      case "scenarioList":
        this.sendScenarioNames();
        return;
      case "scenarioLoad":
        this.loadScenario(message.name);
        return;
      case "scenarioSave":
        this.saveScenario(message.name, message.steps);
        return;
      case "scenarioRun":
        await this.runScenario(message.steps);
        return;
      case "loadTest":
        await this.loadTest(message.draft, message.count);
        return;
      case "snapshotSave":
        await this.saveSnapshot();
        return;
      case "diff":
        await this.diff(message.ref);
        return;
      case "streamStart":
        if (!isDraft(message.draft)) {
          this.post({ type: "error", message: "The request is malformed. Nothing was started." });
          return;
        }
        await this.startLive(message.draft);
        return;
      case "streamStop":
        this.live?.stop("Stopped by you.");
        return;
      default:
        return;
    }
  }

  private operations(): StudioOperation[] {
    return (this.state.app?.operations ?? []).map((operation) => ({
      name: operation.name,
      unit: operation.unit,
      method: operation.method,
      path: operation.path,
      access: operation.access,
      streams: operation.streams,
      mcp: operation.mcp,
      params: operation.params,
    }));
  }

  private async identities(): Promise<StudioIdentity[]> {
    const configured = vscode.workspace
      .getConfiguration("vector2api")
      .get<Array<{ name: string; tenant?: string; role?: string }>>("studio.identities", []);
    const result: StudioIdentity[] = [];
    for (const item of configured) {
      const token = await this.context.secrets.get(`${TOKEN_PREFIX}${item.name}`);
      // Only whether a token exists. The value never leaves the host.
      result.push({ name: item.name, tenant: item.tenant ?? "", role: item.role ?? "", hasToken: token !== undefined });
    }
    return result;
  }

  private async sendInit(): Promise<void> {
    this.post({
      type: "init",
      operations: this.operations(),
      identities: await this.identities(),
      errorCodes: this.state.app?.error_codes ?? [],
      url: vscode.workspace.getConfiguration("vector2api").get<string>("studio.url", "https://localhost:8443"),
      projectOpen: this.state.projectRoot !== undefined,
    });
    this.sendSaved();
    this.sendScenarioNames();
  }

  private savedDirectory(): string | undefined {
    const root = this.state.projectRoot ?? findProjectRoot();
    return root ? path.join(root, REQUESTS_DIR) : undefined;
  }

  private listNames(directory: string | undefined): string[] {
    return directory && fs.existsSync(directory)
      ? fs.readdirSync(directory).filter((file) => file.endsWith(".json")).map((file) => file.slice(0, -5)).sort()
      : [];
  }

  private sendSaved(): void {
    this.post({ type: "saved", names: this.listNames(this.savedDirectory()) });
  }

  private scenariosDirectory(): string | undefined {
    const root = this.state.projectRoot ?? findProjectRoot();
    return root ? path.join(root, SCENARIOS_DIR) : undefined;
  }

  private sendScenarioNames(): void {
    this.post({ type: "scenarios", names: this.listNames(this.scenariosDirectory()) });
  }

  // Checks the target once: a non-local address needs a confirm, and the CLI call is built.
  private async prepare(draft: SavedDraft, transport: string, options: { load?: number; confirmed?: boolean }): Promise<Prepared | string> {
    const app = this.state.app;
    if (!this.state.projectRoot || !app) {
      return "No Vector2API project is open.";
    }
    if (transport !== "http3") {
      return "The CLI sends HTTP/3 only for now.";
    }
    const operation = app.operations.find((item) => item.name === draft.operation);
    if (!operation) {
      return `${draft.operation} is not an operation of this app.`;
    }
    const config = vscode.workspace.getConfiguration("vector2api");
    const url = config.get<string>("studio.url", "https://localhost:8443");
    const timeout = config.get<number>("requestTimeoutSeconds", 10);
    if (!isLocalUrl(url) && !options.confirmed) {
      const choice = await vscode.window.showWarningMessage(`Send this call to ${url}? It is not this computer.`, { modal: true }, "Send");
      if (choice !== "Send") {
        return "Cancelled. Nothing was sent.";
      }
    }
    let env: NodeJS.ProcessEnv | undefined;
    if (draft.identity) {
      const token = await this.context.secrets.get(`${TOKEN_PREFIX}${draft.identity}`);
      if (token === undefined) {
        return `Store a token for ${draft.identity} first (command: Store a token for a Studio identity).`;
      }
      // The token goes to the CLI through its environment, never on the command line.
      env = { VECTOR_TOKEN: token };
    }
    const ca = config.get<string>("studio.caFile", "");
    try {
      const args = buildCallArgs({
        operation: draft.operation,
        values: draft.values,
        body: draft.body,
        url,
        ca: ca || undefined,
        timeoutSeconds: timeout,
        load: options.load,
      });
      const calls = options.load ?? 1;
      return { args, env, timeoutMs: Math.min((timeout + 1) * calls * 1000 + 10_000, 30 * 60 * 1000) };
    } catch (error) {
      return (error as Error).message;
    }
  }

  private async run(prepared: Prepared): Promise<RunResult | string> {
    try {
      const result = await runCli(prepared.args, {
        cwd: this.state.projectRoot ?? "",
        env: prepared.env,
        timeoutMs: prepared.timeoutMs,
      });
      return result.timedOut ? `No answer within ${prepared.timeoutMs / 1000} seconds.` : result;
    } catch (error) {
      return (error as Error).message;
    }
  }

  private async send(draft: SavedDraft, transport: string): Promise<void> {
    if (this.running) {
      this.post({ type: "error", message: "Wait for the running call or scenario to finish." });
      return;
    }
    const prepared = await this.prepare(draft, transport, {});
    if (typeof prepared === "string") {
      this.post({ type: "error", message: prepared });
      return;
    }
    this.running = true;
    try {
      const target = this.state.app?.operations.find((item) => item.name === draft.operation);
      if (target) {
        await this.rememberBaseline(target.path);
      }
      const outcome = await this.run(prepared);
      if (typeof outcome === "string") {
        this.post({ type: "error", message: outcome });
        return;
      }
      let answer: CallResult;
      try {
        answer = parseCall(outcome.stdout);
      } catch (error) {
        // The CLI printed no JSON: a refused call, a connection error or a bad flag.
        const detail = outcome.stderr.trim() || (error instanceof ParseError ? error.message : "The call returned no answer.");
        this.post({ type: "error", message: detail });
        return;
      }
      const operation = this.state.app?.operations.find((item) => item.name === answer.operation);
      const pulse = operation ? await this.pulseFor(operation.path) : { record: null, note: "" };
      this.post({
        type: "response",
        operation: answer.operation,
        status: answer.status,
        elapsedMs: answer.elapsed_ms,
        body: answer.body,
        pulse: pulse.record,
        pulseNote: pulse.note,
      });
    } finally {
      this.running = false;
    }
  }

  // Pulse writes its records a moment after the answer. The host remembers the newest record
  // of each route before a call, and after the call it takes the record that came after it.
  // That keeps an older call from showing up as this one.
  private async readRoute(route: string): Promise<PulseRecord[] | string> {
    const root = this.state.projectRoot;
    if (!root) {
      return "No Vector2API project is open.";
    }
    try {
      const outcome = await runCli(["pulse", "--route", route, "--limit", "100"], { cwd: root, timeoutMs: 10_000 });
      if (outcome.code !== 0) {
        return `Pulse could not be read: ${outcome.stderr.trim() || "unknown error"}`;
      }
      return parsePulse(outcome.stdout);
    } catch (error) {
      return `Pulse could not be read: ${(error as Error).message}`;
    }
  }

  private async rememberBaseline(route: string): Promise<void> {
    if (this.pulseBaseline.has(route)) {
      return;
    }
    const records = await this.readRoute(route);
    if (typeof records !== "string") {
      this.pulseBaseline.set(route, records.length === 0 ? null : recordKey(records[records.length - 1]));
    }
  }

  private async pulseFor(route: string): Promise<{ record: PulseRecord | null; note: string }> {
    const baseline = this.pulseBaseline.get(route);
    if (baseline === undefined) {
      return { record: null, note: "Pulse was not read before the call, so this call's record cannot be told apart. Send again." };
    }
    for (let attempt = 0; attempt < 4; attempt++) {
      if (attempt > 0) {
        await delay(250);
      }
      const records = await this.readRoute(route);
      if (typeof records === "string") {
        return { record: null, note: records };
      }
      const record = freshRecord(records, route, baseline);
      if (records.length > 0) {
        this.pulseBaseline.set(route, recordKey(records[records.length - 1]));
      }
      if (record) {
        return { record, note: "" };
      }
    }
    return {
      record: null,
      note: "No new Pulse record for this route. Pulse is off unless vector.toml has [pulse] enabled = true, and it keeps only the requests its sample_every setting picks.",
    };
  }

  private async save(name: string, draft: SavedDraft): Promise<void> {
    const directory = this.savedDirectory();
    if (!directory) {
      this.post({ type: "error", message: "No Vector2API project is open." });
      return;
    }
    if (!isDraft(draft)) {
      this.post({ type: "error", message: "The request is malformed. Nothing was saved." });
      return;
    }
    if (draft.body.trim() !== "") {
      try {
        JSON.parse(draft.body);
      } catch {
        this.post({ type: "error", message: "The body is not valid JSON. Nothing was saved." });
        return;
      }
    }
    try {
      const file = requestFileName(name);
      const request: SavedRequest = {
        version: 1,
        operation: draft.operation,
        values: draft.values,
        body: draft.body,
        identity: draft.identity,
        transport: "http3",
      };
      fs.mkdirSync(directory, { recursive: true });
      fs.writeFileSync(path.join(directory, file), serializeRequest(request), "utf8");
      this.post({ type: "notice", message: `Saved ${REQUESTS_DIR}/${file}. Commit it with the code.` });
      this.sendSaved();
    } catch (error) {
      this.post({ type: "error", message: (error as Error).message });
    }
  }

  private async load(name: string): Promise<void> {
    const directory = this.savedDirectory();
    if (!directory) {
      return;
    }
    try {
      const file = requestFileName(name);
      const request = parseRequest(fs.readFileSync(path.join(directory, file), "utf8"));
      this.post({
        type: "draft",
        name,
        draft: {
          operation: request.operation,
          values: request.values,
          body: request.body,
          identity: request.identity,
        },
      });
    } catch (error) {
      this.post({ type: "error", message: (error as Error).message });
    }
  }

  // ---- scenarios -----------------------------------------------------------

  // The editor's steps as a scenario. Any bad line stops the save or the run before anything is sent.
  private scenarioFrom(steps: StepDraft[]): Scenario {
    if (!Array.isArray(steps) || steps.length === 0 || steps.length > MAX_STEPS) {
      throw new Error(`A scenario has 1 to ${MAX_STEPS} steps.`);
    }
    return {
      version: 1,
      steps: steps.map((step, index) => {
        if (typeof step.request !== "string") {
          throw new Error(`Step ${index + 1} has no saved request.`);
        }
        try {
          requestFileName(step.request);
          return {
            request: step.request,
            checks: parseCheckLines(step.checks ?? ""),
            capture: parseCaptureLines(step.capture ?? ""),
          };
        } catch (error) {
          throw new Error(`Step ${index + 1} (${step.request}): ${(error as Error).message}`);
        }
      }),
    };
  }

  private saveScenario(name: string, steps: StepDraft[]): void {
    const directory = this.scenariosDirectory();
    if (!directory) {
      this.post({ type: "error", message: "No Vector2API project is open." });
      return;
    }
    try {
      const file = requestFileName(name);
      const scenario = this.scenarioFrom(steps);
      fs.mkdirSync(directory, { recursive: true });
      fs.writeFileSync(path.join(directory, file), serializeScenario(scenario), "utf8");
      this.post({ type: "notice", message: `Saved ${SCENARIOS_DIR}/${file}. Commit it with the code.` });
      this.sendScenarioNames();
    } catch (error) {
      this.post({ type: "error", message: (error as Error).message });
    }
  }

  private loadScenario(name: string): void {
    const directory = this.scenariosDirectory();
    if (!directory) {
      return;
    }
    try {
      const file = requestFileName(name);
      const scenario = parseScenario(fs.readFileSync(path.join(directory, file), "utf8"));
      this.post({
        type: "scenario",
        name,
        steps: scenario.steps.map((step) => ({
          request: step.request,
          checks: formatCheckLines(step.checks),
          capture: formatCaptureLines(step.capture),
        })),
      });
    } catch (error) {
      this.post({ type: "error", message: (error as Error).message });
    }
  }

  // Runs the steps in order. Each step fills {{name}} from the answers before it, sends one
  // saved request, and checks the answer. The first failing step stops the run.
  private async runScenario(steps: StepDraft[]): Promise<void> {
    if (this.running) {
      this.post({ type: "error", message: "Wait for the running call or scenario to finish." });
      return;
    }
    let scenario: Scenario;
    try {
      scenario = this.scenarioFrom(steps);
    } catch (error) {
      this.post({ type: "error", message: (error as Error).message });
      return;
    }
    const directory = this.savedDirectory();
    const variables: Record<string, unknown> = {};
    this.running = true;
    let confirmed = false;
    let stoppedAt: number | null = null;
    try {
      for (let index = 0; index < scenario.steps.length; index++) {
        const step = scenario.steps[index];
        const fail = (problem: string) => {
          this.post({
            type: "scenarioStep",
            index,
            request: step.request,
            ok: false,
            status: null,
            elapsedMs: null,
            checks: [],
            captured: {},
            problem,
          });
          stoppedAt = index;
        };
        let request: SavedRequest;
        try {
          if (!directory) {
            throw new Error("No Vector2API project is open.");
          }
          request = parseRequest(fs.readFileSync(path.join(directory, requestFileName(step.request)), "utf8"));
        } catch (error) {
          fail(`Cannot read the saved request ${step.request}: ${(error as Error).message}`);
          break;
        }
        const values: Record<string, string> = {};
        const missing: string[] = [];
        for (const [key, value] of Object.entries(request.values)) {
          const filled = fillTemplate(value, variables);
          values[key] = filled.text;
          missing.push(...filled.missing);
        }
        const body = fillBody(request.body, variables);
        missing.push(...body.missing);
        if (missing.length > 0) {
          fail(`No earlier step captured ${[...new Set(missing)].join(", ")}.`);
          break;
        }
        const draft: SavedDraft = { operation: request.operation, values, body: body.text, identity: request.identity };
        const prepared = await this.prepare(draft, "http3", { confirmed });
        if (typeof prepared === "string") {
          fail(prepared);
          break;
        }
        confirmed = true;
        const outcome = await this.run(prepared);
        if (typeof outcome === "string") {
          fail(outcome);
          break;
        }
        let answer: CallResult;
        try {
          answer = parseCall(outcome.stdout);
        } catch {
          fail(outcome.stderr.trim() || "The call returned no answer.");
          break;
        }
        const checks = evaluateChecks(step.checks, { status: answer.status, elapsedMs: answer.elapsed_ms, body: answer.body });
        const captured = captureVariables(answer.body, step.capture);
        Object.assign(variables, captured);
        const ok = checks.every((item) => item.ok);
        this.post({
          type: "scenarioStep",
          index,
          request: step.request,
          ok,
          status: answer.status,
          elapsedMs: answer.elapsed_ms,
          checks,
          captured: Object.fromEntries(Object.entries(captured).map(([name, value]) => [name, displayValue(value)])),
          problem: ok ? "" : "A check failed. The steps after it did not run.",
        });
        if (!ok) {
          stoppedAt = index;
          break;
        }
      }
    } finally {
      this.running = false;
    }
    this.post({ type: "scenarioDone", passed: stoppedAt === null, stoppedAt });
  }

  // ---- load test -----------------------------------------------------------

  private async loadTest(draft: SavedDraft, count: number): Promise<void> {
    if (this.running) {
      this.post({ type: "error", message: "Wait for the running call or scenario to finish." });
      return;
    }
    if (!Number.isInteger(count) || count < 1 || count > MAX_LOAD) {
      this.post({ type: "error", message: `Choose between 1 and ${MAX_LOAD} calls.` });
      return;
    }
    const prepared = await this.prepare(draft, "http3", { load: count });
    if (typeof prepared === "string") {
      this.post({ type: "error", message: prepared });
      return;
    }
    this.running = true;
    try {
      const outcome = await this.run(prepared);
      if (typeof outcome === "string") {
        this.post({ type: "error", message: outcome });
        return;
      }
      try {
        const result = parseLoad(outcome.stdout);
        const summary: LoadSummary = {
          operation: result.operation,
          count: result.load.count,
          errors: result.load.errors,
          p50Ms: result.load.p50_ms,
          p95Ms: result.load.p95_ms,
          maxMs: result.load.max_ms,
        };
        this.post({ type: "load", summary });
      } catch (error) {
        this.post({ type: "error", message: outcome.stderr.trim() || (error as Error).message });
      }
    } finally {
      this.running = false;
    }
  }

  // ---- live streams --------------------------------------------------------

  private async startLive(draft: SavedDraft): Promise<void> {
    const root = this.state.projectRoot;
    const app = this.state.app;
    if (!root || !app) {
      this.post({ type: "error", message: "No Vector2API project is open." });
      return;
    }
    const operation = app.operations.find((item) => item.name === draft.operation);
    if (!operation) {
      this.post({ type: "error", message: `${draft.operation} is not an operation of this app.` });
      return;
    }
    if (!operation.streams) {
      this.post({ type: "error", message: `${draft.operation} is not a stream.` });
      return;
    }
    if (this.live || this.running) {
      this.post({ type: "error", message: "Stop the running stream or call first." });
      return;
    }
    const config = vscode.workspace.getConfiguration("vector2api");
    const url = config.get<string>("studio.url", "https://localhost:8443");
    if (!isLocalUrl(url)) {
      const choice = await vscode.window.showWarningMessage(`Open a live stream to ${url}? It is not this computer.`, { modal: true }, "Open");
      if (choice !== "Open") {
        this.post({ type: "notice", message: "Cancelled. Nothing was opened." });
        return;
      }
    }
    let token: string | undefined;
    if (draft.identity) {
      token = await this.context.secrets.get(`${TOKEN_PREFIX}${draft.identity}`);
      if (token === undefined) {
        this.post({ type: "error", message: `Store a token for ${draft.identity} first (command: Store a token for a Studio identity).` });
        return;
      }
    }
    let target: string;
    try {
      target = streamTarget(operation.path, operation.params.path, operation.params.query.map((item) => item.name), draft.values);
    } catch (error) {
      this.post({ type: "error", message: (error as Error).message });
      return;
    }
    // The CA: the setting, or the dev certificate of the project for this computer.
    const configured = config.get<string>("studio.caFile", "");
    const ca = configured !== "" ? configured : isLocalUrl(url) ? path.join(root, ".vector", "cert.pem") : "";
    if (ca !== "" && !fs.existsSync(ca)) {
      this.post({ type: "error", message: `No certificate at ${ca}. Run vector dev once, or set vector2api.studio.caFile.` });
      return;
    }
    const stream = new LiveStream(
      (item, index) => this.post({ type: "streamItem", index, event: item.event, data: item.data }),
      (reason, count) => {
        this.live = undefined;
        this.post({ type: "streamEnd", reason, count });
      },
    );
    this.live = stream;
    try {
      stream.start({ url, target, token, ca: ca || undefined });
      this.post({ type: "streamStarted", operation: operation.name });
    } catch (error) {
      this.live = undefined;
      this.post({ type: "error", message: (error as Error).message });
    }
  }

  // ---- API snapshots and diff ---------------------------------------------

  private async saveSnapshot(): Promise<void> {
    const root = this.state.projectRoot;
    if (!root) {
      this.post({ type: "error", message: "No Vector2API project is open." });
      return;
    }
    const outcome = await this.run({ args: buildExplainArgs(appTarget()), timeoutMs: 30_000 });
    if (typeof outcome === "string" || outcome.code !== 0) {
      this.post({ type: "error", message: typeof outcome === "string" ? outcome : outcome.stderr.trim() || "explain failed" });
      return;
    }
    try {
      parseExplain(outcome.stdout); // refuse to save what this extension cannot read
      const file = path.join(root, SNAPSHOT_FILE);
      fs.mkdirSync(path.dirname(file), { recursive: true });
      fs.writeFileSync(file, outcome.stdout, "utf8");
      this.post({ type: "snapshot", path: SNAPSHOT_FILE });
    } catch (error) {
      this.post({ type: "error", message: (error as Error).message });
    }
  }

  // Compares the app now with a snapshot: the saved file (ref "") or the file as it was at a git ref.
  private async diff(ref: string): Promise<void> {
    const root = this.state.projectRoot;
    const app = this.state.app;
    if (!root || !app) {
      this.post({ type: "error", message: "No Vector2API project is open." });
      return;
    }
    let text: string;
    let source: string;
    try {
      if (ref.trim() === "") {
        source = `the saved snapshot ${SNAPSHOT_FILE}`;
        text = fs.readFileSync(path.join(root, SNAPSHOT_FILE), "utf8");
      } else {
        if (!REF.test(ref.trim()) || ref.includes("..")) {
          throw new Error("Write a git ref such as HEAD~1, main or a commit id.");
        }
        source = `${ref.trim()} (${SNAPSHOT_FILE})`;
        text = await gitShow(root, ref.trim(), `./${SNAPSHOT_FILE.split(path.sep).join("/")}`);
      }
      const before: AppInfo = parseExplain(text);
      const changes: OperationChange[] = diffApi(
        before.operations.map(shapeOf),
        app.operations.map(shapeOf),
      );
      this.post({ type: "diff", source, changes });
    } catch (error) {
      const message = (error as NodeJS.ErrnoException).code === "ENOENT"
        ? "No snapshot yet. Save one first, and commit it to compare with a git ref later."
        : (error as Error).message;
      this.post({ type: "error", message });
    }
  }
}

function gitShow(cwd: string, ref: string, file: string): Promise<string> {
  return new Promise((resolve, reject) => {
    execFile(
      "git",
      ["show", `${ref}:${file}`],
      { cwd, timeout: 15_000, maxBuffer: 4 * 1024 * 1024, windowsHide: true },
      (error, stdout, stderr) => {
        if (error) {
          reject(new Error(stderr.trim() || `git could not show ${ref}:${file}`));
          return;
        }
        resolve(stdout);
      },
    );
  });
}

function delay(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function isDraft(value: unknown): value is SavedDraft {
  if (typeof value !== "object" || value === null) {
    return false;
  }
  const draft = value as Partial<SavedDraft>;
  if (typeof draft.operation !== "string" || typeof draft.body !== "string") {
    return false;
  }
  if (draft.identity !== null && typeof draft.identity !== "string") {
    return false;
  }
  if (typeof draft.values !== "object" || draft.values === null) {
    return false;
  }
  return Object.values(draft.values).every((item) => typeof item === "string");
}
