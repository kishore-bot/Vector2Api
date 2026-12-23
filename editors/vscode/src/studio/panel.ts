import * as crypto from "crypto";
import { execFile } from "child_process";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import * as vscode from "vscode";
import { RunResult, resolveCli, runCli } from "../cli";
import { output } from "../commands";
import { DevServer } from "../devserver";
import { PULSE_BLOCK, ProjectFacts, canAddPulse, readProjectFacts, urlMismatch } from "../core/devserver";
import { VENV_SCRIPT, setupCard } from "../core/setup";
import { modelsOf } from "../core/openapi";
import { buildCallArgs, buildExplainArgs, curlCommand, isLocalUrl, streamTarget } from "../core/args";
import { OperationChange, diffApi, shapeOf } from "../core/diff";
import { NativeManifest, parseManifest, runsIn } from "../core/native";
import { coverage, operationSchemas, routeKey, sampleBody } from "../core/openapi";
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
import { goToOperation } from "../tree";
import {
  HostMessage,
  LoadSummary,
  ServerView,
  SavedDraft,
  StepDraft,
  StudioIdentity,
  StudioOperation,
  StudioSchema,
  WebviewMessage,
} from "./protocol";
import { studioHtml } from "./html";
import { fetchJson } from "./fetch";
import { LiveStream } from "./live";
import { shareNote } from "../core/requests";

// Vector Studio: one webview panel. The host runs the CLI and owns tokens; the page
// only builds requests and shows answers.

const REQUESTS_DIR = path.join(".vector", "requests");
const SCENARIOS_DIR = path.join(".vector", "scenarios");
const SNAPSHOT_FILE = path.join(".vector", "api-snapshot.json");
const MANIFEST_FILE = path.join(".vector", "native", "app.manifest");
// A live /openapi.json is used only when it has most of the routes that explain lists;
// otherwise another app (or an older run of this one) answers on that port.
const LIVE_COVERAGE = 0.8;
const LIVE_TIMEOUT_MS = 1500;
const MAX_LOAD = 1000;
const REF = /^[A-Za-z0-9][A-Za-z0-9._/~^-]{0,199}$/;

interface Prepared {
  args: string[];
  env?: NodeJS.ProcessEnv;
  timeoutMs: number;
}

// What Studio's quick actions need from the rest of the extension.
export interface StudioActions {
  server: DevServer;
  check(): Promise<number>; // the number of problems
}

export class StudioPanel {
  private static current: StudioPanel | undefined;

  static open(context: vscode.ExtensionContext, state: ProjectState, actions: StudioActions, operation?: string, mode?: "logs"): void {
    if (!StudioPanel.current) {
      StudioPanel.current = new StudioPanel(context, state, actions);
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
    if (mode === "logs") {
      studio.pendingLogs = true;
      if (studio.pageReady) {
        studio.focusPending();
      }
    }
  }

  // The keybinding of Ctrl+K while Studio has the focus: the page opens its search.
  static palette(): void {
    StudioPanel.current?.post({ type: "palette" });
  }

  static get isOpen(): boolean {
    return StudioPanel.current !== undefined;
  }

  private readonly panel: vscode.WebviewPanel;
  private readonly disposables: vscode.Disposable[] = [];
  private pageReady = false;
  private pendingOperation: string | undefined;
  private pendingLogs = false;
  private disposed = false;
  private models: Array<{ name: string; operations: string[] }> = [];
  private running = false;
  private live: LiveStream | undefined;
  private readonly pulseBaseline = new Map<string, string | null>();
  private manifest: { data: NativeManifest; source: string } | undefined;
  private schemas: { version: number; source: string; note: string; byName: Record<string, StudioSchema> } | undefined;
  private schemaLoad: Promise<void> | undefined;

  private constructor(
    private readonly context: vscode.ExtensionContext,
    private readonly state: ProjectState,
    private readonly actions: StudioActions,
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
      mediaUri: webview.asWebviewUri(vscode.Uri.joinPath(context.extensionUri, "media")).toString(),
    });
    this.panel.iconPath = vscode.Uri.joinPath(context.extensionUri, "media", "icon.png");
    const server = actions.server;
    server.watch(true);
    this.disposables.push(
      webview.onDidReceiveMessage((message: unknown) => void this.handle(message)),
      state.onDidChange(() => {
        this.readManifest();
        void this.sendInit();
        this.sendServer();
        if (this.pageReady) {
          void this.sendSchemas(false); // the code changed: the body shapes may have too
        }
      }),
      // A new identity or a stored token shows at once, without reopening the Studio.
      vscode.workspace.onDidChangeConfiguration((event) => {
        if (event.affectsConfiguration("vector2api")) {
          void this.sendInit();
          this.sendServer();
        }
      }),
      context.secrets.onDidChange((event) => {
        if (event.key.startsWith(TOKEN_PREFIX)) {
          void this.sendInit();
        }
      }),
      this.panel.onDidDispose(() => this.dispose()),
      server.onState(() => this.sendServer()),
      server.onLines((lines) => this.post({ type: "logs", lines, reset: false })),
      server.onClear(() => this.post({ type: "logs", lines: [], reset: true })),
      server.onStrip((strip) => this.post({ type: "strip", strip })),
    );
    this.readManifest();
  }

  // The manifest of the last `vector build --native`, if the project has one. It says why a
  // route needs Python, and which other parts of the app run Python (jobs, hooks, protocols).
  private readManifest(): void {
    const root = this.state.projectRoot;
    this.manifest = undefined;
    if (!root) {
      return;
    }
    const file = path.join(root, MANIFEST_FILE);
    try {
      const stat = fs.statSync(file);
      this.manifest = {
        data: parseManifest(fs.readFileSync(file, "utf8")),
        source: `${MANIFEST_FILE.split(path.sep).join("/")} (${stat.mtime.toLocaleString()})`,
      };
    } catch {
      this.manifest = undefined; // no manifest yet, or one this extension cannot read
    }
  }

  private focusPending(): void {
    if (this.pendingLogs) {
      this.pendingLogs = false;
      this.post({ type: "mode", mode: "logs" });
    }
    const name = this.pendingOperation;
    if (name === undefined) {
      return;
    }
    this.pendingOperation = undefined;
    this.post({ type: "draft", name: "", draft: { operation: name, values: {}, body: "", identity: null } });
  }

  private dispose(): void {
    StudioPanel.current = undefined;
    this.disposed = true;
    this.live?.stop("The Studio was closed.");
    while (this.disposables.length > 0) {
      this.disposables.pop()?.dispose();
    }
    this.actions.server.watch(false); // after the listeners are gone: it may say something

  }

  private post(message: HostMessage): void {
    if (!this.disposed) {
      void this.panel.webview.postMessage(message);
    }
  }

  private async handle(raw: unknown): Promise<void> {
    const message = raw as WebviewMessage;
    switch (message?.type) {
      case "ready":
        this.pageReady = true;
        await this.sendInit();
        this.sendServer();
        this.post({ type: "logs", lines: this.actions.server.lines, reset: true });
        this.post({ type: "strip", strip: this.actions.server.strip });
        this.focusPending();
        await this.sendSchemas(false);
        return;
      case "server":
        await this.serverAction(message.action);
        return;
      case "check":
        await this.check();
        return;
      case "buildNative":
        await this.buildNative();
        return;
      case "setup":
        await this.setupAction(message.action);
        return;
      case "enablePulse":
        await this.enablePulse();
        return;
      case "logsClear":
        this.actions.server.clear();
        return;
      case "openRecord":
        this.openRecord(String(message.ref));
        return;
      case "copyText":
        if (typeof message.text === "string") {
          await vscode.env.clipboard.writeText(message.text);
          this.post({ type: "notice", message: "Copied." });
        }
        return;
      case "schemas":
        await this.sendSchemas(message.force === true);
        return;
      case "copyCurl":
        if (isDraft(message.draft)) {
          await this.copyCurl(message.draft);
        }
        return;
      case "goTo": {
        const operation = this.state.app?.operations.find((item) => item.name === message.operation);
        if (operation) {
          await goToOperation(this.state.projectRoot, operation);
        }
        return;
      }
      case "nativeCheck":
        await this.nativeCheck();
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
        await this.saveScenario(message.name, message.steps);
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
      declared: operation.native_row ?? (operation.native_page ? "page" : null),
      runsIn: runsIn(operation, this.manifest?.data),
      hasSource: operation.source !== null,
      params: operation.params,
    }));
  }

  // ---- body shapes from OpenAPI ----------------------------------------------

  // The live /openapi.json of the running app when it answers and matches the code, otherwise
  // `vector export openapi` into a temporary file. Kept until the app reloads.
  private async sendSchemas(force: boolean): Promise<void> {
    const app = this.state.app;
    if (!app || !this.state.projectRoot) {
      return;
    }
    if (force || !this.schemas || this.schemas.version !== this.state.version) {
      this.schemaLoad ??= this.loadSchemas().finally(() => {
        this.schemaLoad = undefined;
      });
      await this.schemaLoad;
    }
    if (this.schemas) {
      this.post({
        type: "schemas",
        source: this.schemas.source,
        note: this.schemas.note,
        byName: this.schemas.byName,
        models: this.models,
      });
    }
  }

  private async loadSchemas(): Promise<void> {
    const root = this.state.projectRoot;
    const app = this.state.app;
    if (!root || !app) {
      return;
    }
    const version = this.state.version;
    const config = vscode.workspace.getConfiguration("vector2api");
    const url = config.get<string>("studio.url", "https://localhost:8443");
    let doc: unknown;
    let source = "";
    let note = "";
    if (isLocalUrl(url)) {
      const configured = config.get<string>("studio.caFile", "");
      const ca = configured !== "" ? configured : path.join(root, ".vector", "cert.pem");
      try {
        const live = await fetchJson(`${url.replace(/\/+$/, "")}/openapi.json`, {
          ca: fs.existsSync(ca) ? ca : undefined,
          timeoutMs: LIVE_TIMEOUT_MS,
        });
        if (coverage(operationSchemas(live), app.operations) >= LIVE_COVERAGE) {
          doc = live;
          source = `live ${url}/openapi.json`;
        } else {
          note = `The app at ${url} does not match this code, so its /openapi.json was not used.`;
        }
      } catch {
        // No dev server, no TCP listener, or no /openapi.json route: use the export.
      }
    }
    if (doc === undefined) {
      const exported = await this.exportOpenApi();
      if (typeof exported === "string") {
        this.schemas = { version, source: "", note: exported, byName: {} };
        return;
      }
      doc = exported;
      source = "vector export openapi";
    }
    const byRoute = operationSchemas(doc);
    const nameOf = new Map(app.operations.map((operation) => [routeKey(operation.method, operation.path), operation.name]));
    this.models = modelsOf(doc).map((model) => ({
      name: model.name,
      operations: model.routes.map((route) => nameOf.get(route)).filter((name): name is string => name !== undefined),
    }));
    const byName: Record<string, StudioSchema> = {};
    for (const operation of app.operations) {
      const found = byRoute.get(routeKey(operation.method, operation.path));
      if (!found) {
        continue;
      }
      byName[operation.name] = {
        params: found.params,
        bodyText: found.bodyText,
        answerText: found.answerText,
        sampleRequired: sampleBody(found.body, doc, false),
        sampleAll: sampleBody(found.body, doc, true),
      };
    }
    this.schemas = { version, source, note, byName };
  }

  // `vector export openapi` writes into a folder of our own, never the project's docs/openapi.json.
  private async exportOpenApi(): Promise<unknown> {
    let folder: string | undefined;
    try {
      // The CLI refuses a path under a symbolic link, and the temp folder can be one (macOS).
      folder = fs.mkdtempSync(path.join(fs.realpathSync(os.tmpdir()), "vector-studio-"));
      const file = path.join(folder, "openapi.json");
      const outcome = await this.run({ args: ["export", "openapi", appTarget(), "--output", file], timeoutMs: 60_000 });
      if (typeof outcome === "string") {
        return `Body shapes are not known: ${outcome}`;
      }
      if (outcome.code !== 0) {
        return `Body shapes are not known: ${outcome.stderr.trim().split("\n").pop() ?? "vector export failed"}`;
      }
      return JSON.parse(fs.readFileSync(file, "utf8"));
    } catch (error) {
      return `Body shapes are not known: ${(error as Error).message}`;
    } finally {
      if (folder) {
        fs.rmSync(folder, { recursive: true, force: true });
      }
    }
  }

  // ---- runs in Rust or needs Python -----------------------------------------

  // `vector build --native` for the dev flavor, into a temporary file, so the project's own
  // manifest is not overwritten. Its reasons then show on each route.
  private async nativeCheck(): Promise<void> {
    const root = this.state.projectRoot;
    if (!root) {
      this.post({ type: "error", message: "No Vector2API project is open." });
      return;
    }
    let folder: string | undefined;
    try {
      folder = fs.mkdtempSync(path.join(fs.realpathSync(os.tmpdir()), "vector-studio-"));
      const file = path.join(folder, "app.manifest");
      const outcome = await this.run({
        args: ["build", appTarget(), "--native", "--flavor", "dev", "--output", file],
        timeoutMs: 60_000,
      });
      if (typeof outcome === "string" || outcome.code !== 0) {
        const detail = typeof outcome === "string" ? outcome : outcome.stderr.trim().split("\n").pop() ?? "failed";
        this.post({ type: "notice", message: `vector build --native: ${detail}` });
        return;
      }
      this.manifest = { data: parseManifest(fs.readFileSync(file, "utf8")), source: "vector build --native --flavor dev (just now)" };
      const summary = outcome.stdout.split("\n").find((line) => line.includes("run without Python")) ?? "";
      await this.sendInit();
      this.post({ type: "notice", message: `vector build --native: ${summary.replace(/^wrote\s+\S+:\s*/, "") || "checked"}` });
    } catch (error) {
      this.post({ type: "notice", message: `vector build --native: ${(error as Error).message}` });
    } finally {
      if (folder) {
        fs.rmSync(folder, { recursive: true, force: true });
      }
    }
  }

  // ---- curl -------------------------------------------------------------------

  private async copyCurl(draft: SavedDraft): Promise<void> {
    const operation = this.state.app?.operations.find((item) => item.name === draft.operation);
    if (!operation) {
      return;
    }
    const url = vscode.workspace.getConfiguration("vector2api").get<string>("studio.url", "https://localhost:8443");
    const text = curlCommand({
      method: operation.method,
      url,
      path: operation.path,
      pathParams: operation.params.path,
      queryParams: operation.params.query.map((item) => item.name),
      values: draft.values,
      body: operation.params.body ? draft.body : null,
      token: operation.access !== "public",
    });
    await vscode.env.clipboard.writeText(text);
    this.post({
      type: "notice",
      message: operation.access === "public" ? "Copied as curl." : "Copied as curl. It reads the token from $VECTOR_TOKEN.",
    });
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
      loadProblem: this.state.loadProblem ?? "",
      native: {
        source: this.manifest?.source ?? "",
        parts: (this.manifest?.data.missing ?? []).map((item) => `${item.part}: ${item.reason}`),
      },
    });
    this.sendSaved();
    this.sendScenarioNames();
    this.sendSetup();
  }

  // ---- header, setup card and quick actions -----------------------------------

  private facts(): ProjectFacts {
    const root = this.state.projectRoot;
    try {
      return readProjectFacts(root ? fs.readFileSync(path.join(root, "vector.toml"), "utf8") : "");
    } catch {
      return readProjectFacts("");
    }
  }

  private sendServer(): void {
    const server = this.actions.server;
    const facts = this.facts();
    const url = vscode.workspace.getConfiguration("vector2api").get<string>("studio.url", "https://localhost:8443");
    let tomlText = "";
    try {
      tomlText = this.state.projectRoot ? fs.readFileSync(path.join(this.state.projectRoot, "vector.toml"), "utf8") : "";
    } catch {
      tomlText = "";
    }
    const view: ServerView = {
      state: server.state,
      facts,
      protocol: facts.httpTcp ? "HTTP/3 + HTTPS/TCP" : "HTTP/3",
      mismatch: urlMismatch(server.state, url),
      pulseNote: server.pulseNote,
      canAddPulse: tomlText !== "" && canAddPulse(tomlText),
    };
    this.post({ type: "server", view });
  }

  private sendSetup(): void {
    const root = this.state.projectRoot;
    const exists = (...parts: string[]) => (root ? fs.existsSync(path.join(root, ...parts)) : false);
    this.post({
      type: "setup",
      card: setupCard({
        platform: process.platform,
        remoteName: vscode.env.remoteName,
        distro: process.env.WSL_DISTRO_NAME ?? "",
        root: root ?? findProjectRoot(),
        cli: root ? resolveCli(root) : "vector",
        cliSetting: vscode.workspace.getConfiguration("vector2api").get<string>("cliPath", "").trim(),
        venv: { dir: exists(".venv"), windowsCli: exists(".venv", "Scripts", "vector.exe"), linuxCli: exists(".venv", "bin", "vector") },
        pyproject: exists("pyproject.toml"),
        problem: this.state.problemKind,
        problemText: this.state.loadProblem ?? "",
      }),
    });
  }

  private async serverAction(action: "run" | "stop" | "restart"): Promise<void> {
    const server = this.actions.server;
    if (action === "stop") {
      await server.stop();
      return;
    }
    if (action === "restart") {
      await server.restart();
      return;
    }
    const problem = await server.start(false);
    if (problem) {
      this.post({ type: "notice", message: problem });
      this.sendSetup();
    }
  }

  private async check(): Promise<void> {
    this.post({ type: "task", what: "check", running: true, message: "Checking…" });
    try {
      const count = await this.actions.check();
      const message = count === 0 ? "vector check: no problems." : `vector check: ${count} problem(s). See the Problems panel.`;
      this.actions.server.note(count === 0 ? "info" : "warn", message);
      this.post({ type: "task", what: "check", running: false, message });
    } catch (error) {
      this.post({ type: "task", what: "check", running: false, message: (error as Error).message });
    }
  }

  // `vector build --native` as the CLI does it by default: writes .vector/native/app.manifest.
  // Its output goes into the logs.
  private async buildNative(): Promise<void> {
    this.post({ type: "task", what: "build", running: true, message: "Building the native manifest…" });
    const server = this.actions.server;
    server.note("info", `$ vector build ${appTarget()} --native`);
    const outcome = await this.run({ args: ["build", appTarget(), "--native"], timeoutMs: 120_000 });
    if (typeof outcome === "string") {
      server.note("error", outcome);
      this.post({ type: "task", what: "build", running: false, message: outcome });
      return;
    }
    for (const line of `${outcome.stdout}\n${outcome.stderr}`.split("\n").filter((item) => item.trim() !== "")) {
      server.note(outcome.code === 0 ? (line.startsWith("needs Python") ? "warn" : "info") : "error", line);
    }
    this.readManifest();
    await this.sendInit();
    const summary = outcome.stdout.split("\n").find((line) => line.includes("run without Python")) ?? "";
    this.post({
      type: "task",
      what: "build",
      running: false,
      message: outcome.code === 0 ? summary.replace(/^wrote\s+/, "Wrote ") || "Built." : `vector build failed. See the logs.`,
    });
  }

  private async setupAction(action: string): Promise<void> {
    const root = this.state.projectRoot ?? findProjectRoot();
    switch (action) {
      case "pickCli": {
        const picked = await vscode.window.showOpenDialog({
          canSelectMany: false,
          openLabel: "Use this vector CLI",
          defaultUri: root ? vscode.Uri.file(root) : undefined,
          filters: process.platform === "win32" ? { Programs: ["exe", "cmd", "bat"], "All files": ["*"] } : undefined,
        });
        if (picked?.[0]) {
          await vscode.workspace.getConfiguration("vector2api").update("cliPath", picked[0].fsPath, vscode.ConfigurationTarget.Workspace);
          await this.state.reload();
        }
        return;
      }
      case "createVenv": {
        if (!root) {
          return;
        }
        await this.createVenv(root);
        return;
      }
      case "openSettings":
        await vscode.commands.executeCommand("workbench.action.openSettings", "vector2api.cliPath");
        return;
      case "reopenWsl": {
        const commands = await vscode.commands.getCommands(true);
        if (commands.includes("remote-wsl.reopenInWSL")) {
          await vscode.commands.executeCommand("remote-wsl.reopenInWSL");
        } else {
          const choice = await vscode.window.showWarningMessage(
            "Reopening in WSL needs the WSL extension (ms-vscode-remote.remote-wsl).",
            "Show the extension",
          );
          if (choice) {
            await vscode.commands.executeCommand("workbench.extensions.search", "ms-vscode-remote.remote-wsl");
          }
        }
        return;
      }
      case "reload":
        await this.state.reload();
        return;
      case "showOutput": {
        // The whole error of the last load (the card shows only its last line), in the Vector2API channel.
        const detail = this.state.problemDetail;
        output.appendLine(`[${new Date().toLocaleTimeString()}] vector explain failed${detail === "" ? ": no error text was kept." : ":"}`);
        if (detail !== "") {
          output.appendLine(detail);
        }
        output.show(true);
        return;
      }
      default:
        return;
    }
  }

  // Vector2API is not on PyPI: `.venv` gets it from a wheel or a checkout folder the user picks. One
  // Python process does both steps, so no shell syntax is involved (PowerShell, cmd and bash differ).
  private async createVenv(root: string): Promise<void> {
    // Windows and Linux dialogs pick files or folders, not both: ask which first.
    const kind = await vscode.window.showQuickPick(
      [
        { label: "Wheel file", description: "a vector2api-….whl", wheel: true },
        { label: "Checkout folder", description: "the Vector2API repository; builds the Rust engine first", wheel: false },
      ],
      { title: "Install Vector2API into .venv from" },
    );
    if (!kind) {
      return;
    }
    const picked = await vscode.window.showOpenDialog({
      title: kind.wheel ? "Pick a Vector2API wheel (.whl)" : "Pick the folder of a Vector2API checkout",
      canSelectFiles: kind.wheel,
      canSelectFolders: !kind.wheel,
      canSelectMany: false,
      filters: kind.wheel ? { "Python wheel": ["whl"] } : undefined,
      openLabel: "Install this",
    });
    if (!picked || picked.length === 0) {
      return;
    }
    const source = picked[0].fsPath;
    // Vector2API names the Python it needs (3.15 now): use that one when it is on the PATH. pip says
    // so plainly when the Python is another one, and the terminal stays open to show it.
    const python = onPath(process.platform === "win32" ? ["python3.15", "python"] : ["python3.15", "python3"]) ?? (process.platform === "win32" ? "python" : "python3");
    const choice = await vscode.window.showInformationMessage(
      `Make ${path.join(root, ".venv")} with ${python} and install ${source} into it? It runs in a terminal you can see. A checkout folder builds the Rust engine first, which takes minutes.`,
      { modal: true },
      "Make .venv",
    );
    if (choice !== "Make .venv") {
      return;
    }
    const script = VENV_SCRIPT;
    const terminal = vscode.window.createTerminal({ name: "Vector2API setup", cwd: root, shellPath: python, shellArgs: ["-c", script, source] });
    terminal.show();
    // Reload when the CLI appears, or when the terminal is closed.
    const watcher = vscode.workspace.createFileSystemWatcher(new vscode.RelativePattern(root, ".venv/{bin/vector,Scripts/vector.exe}"));
    let finished = false;
    const done = async () => {
      if (finished) {
        return;
      }
      finished = true;
      watcher.dispose();
      closed.dispose();
      await this.state.reload();
    };
    watcher.onDidCreate(() => void done());
    const closed = vscode.window.onDidCloseTerminal((item) => {
      if (item === terminal) {
        void done();
      }
    });
  }

  // Adds [flavors.dev.pulse] to vector.toml after a confirm, so every request of the dev app is traced.
  private async enablePulse(): Promise<void> {
    const root = this.state.projectRoot;
    if (!root) {
      return;
    }
    const file = path.join(root, "vector.toml");
    const text = fs.readFileSync(file, "utf8");
    if (!canAddPulse(text)) {
      this.post({ type: "notice", message: "vector.toml has a [pulse] section already. Set enabled = true and sample_every = 1 there." });
      return;
    }
    const choice = await vscode.window.showInformationMessage(
      "Add [flavors.dev.pulse] enabled = true, sample_every = 1 to vector.toml? Only the dev flavor changes. Pulse then traces every request, for the live logs and p99.",
      { modal: true },
      "Add",
    );
    if (choice !== "Add") {
      return;
    }
    fs.writeFileSync(file, text.replace(/\s*$/, "\n") + PULSE_BLOCK, "utf8");
    this.actions.server.note("info", "Turned on Pulse for the dev flavor in vector.toml. vector dev reloads by itself.");
    this.sendServer();
  }

  // A request line of the logs: its Pulse record, and the operation when only one has its route.
  private openRecord(ref: string): void {
    const record = this.actions.server.record(ref) ?? null;
    const candidates = record
      ? (this.state.app?.operations ?? []).filter((item) => item.path === record.route).map((item) => item.name)
      : [];
    this.post({ type: "record", ref, record, operation: candidates.length === 1 ? candidates[0] : null, candidates });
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

  // "Saved ..." and whether it can be committed: a `vector new` project ignores .vector/.
  private async savedNote(relative: string): Promise<string> {
    const root = this.state.projectRoot;
    return shareNote(relative, root ? await gitIgnores(root, relative) : null);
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
    let operation: { name: string; path: string } | undefined;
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
      // The answer shows at once. Pulse writes its record a moment later, so it follows on its own.
      this.post({
        type: "response",
        operation: answer.operation,
        status: answer.status,
        elapsedMs: answer.elapsed_ms,
        headers: Array.isArray(answer.headers) ? answer.headers.filter(isHeader) : [],
        body: answer.body,
      });
      operation = this.state.app?.operations.find((item) => item.name === answer.operation);
    } finally {
      this.running = false;
    }
    if (operation) {
      const pulse = await this.pulseFor(operation.path);
      this.post({ type: "pulse", operation: operation.name, pulse: pulse.record, note: pulse.note });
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
      this.post({ type: "notice", message: await this.savedNote(path.join(REQUESTS_DIR, file)) });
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

  private async saveScenario(name: string, steps: StepDraft[]): Promise<void> {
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
      this.post({ type: "notice", message: await this.savedNote(path.join(SCENARIOS_DIR, file)) });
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
      this.post({ type: "snapshot", path: SNAPSHOT_FILE, note: await this.savedNote(SNAPSHOT_FILE) });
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

function isHeader(value: unknown): value is [string, string] {
  return Array.isArray(value) && value.length === 2 && typeof value[0] === "string" && typeof value[1] === "string";
}

// Whether Git ignores a file of the project: true, false, or null when this is no Git work tree.
function gitIgnores(cwd: string, file: string): Promise<boolean | null> {
  return new Promise((resolve) => {
    execFile("git", ["check-ignore", "-q", "--", file], { cwd, timeout: 5_000, windowsHide: true }, (error) => {
      if (!error) {
        resolve(true);
        return;
      }
      resolve((error as { code?: unknown }).code === 1 ? false : null);
    });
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

// The first of these programs found on the PATH, or undefined.
function onPath(names: string[]): string | undefined {
  const dirs = (process.env.PATH ?? "").split(path.delimiter).filter((dir) => dir !== "");
  const endings = process.platform === "win32" ? [".exe", ".cmd", ".bat", ""] : [""];
  for (const name of names) {
    for (const dir of dirs) {
      for (const ending of endings) {
        if (fs.existsSync(path.join(dir, name + ending))) {
          return name;
        }
      }
    }
  }
  return undefined;
}
