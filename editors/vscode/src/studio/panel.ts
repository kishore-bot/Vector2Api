import * as crypto from "crypto";
import * as fs from "fs";
import * as path from "path";
import * as vscode from "vscode";
import { RunResult, runCli } from "../cli";
import { buildCallArgs, isLocalUrl } from "../core/args";
import { parseCall, ParseError } from "../core/parse";
import { parseRequest, requestFileName, serializeRequest } from "../core/requests";
import { CallResult, SavedRequest } from "../core/types";
import { findProjectRoot } from "../project";
import { ProjectState } from "../state";
import { TOKEN_PREFIX } from "../commands";
import { SavedDraft, HostMessage, StudioIdentity, StudioOperation, WebviewMessage } from "./protocol";
import { studioHtml } from "./html";

// Vector Studio: one webview panel. The host runs the CLI and owns tokens; the page
// only builds requests and shows answers.

const REQUESTS_DIR = path.join(".vector", "requests");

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
      url: vscode.workspace.getConfiguration("vector2api").get<string>("studio.url", "https://localhost:8443"),
      projectOpen: this.state.projectRoot !== undefined,
    });
    this.sendSaved();
  }

  private savedDirectory(): string | undefined {
    const root = this.state.projectRoot ?? findProjectRoot();
    return root ? path.join(root, REQUESTS_DIR) : undefined;
  }

  private sendSaved(): void {
    const directory = this.savedDirectory();
    const names = directory && fs.existsSync(directory)
      ? fs.readdirSync(directory).filter((file) => file.endsWith(".json")).map((file) => file.slice(0, -5)).sort()
      : [];
    this.post({ type: "saved", names });
  }

  private async send(draft: SavedDraft, transport: string): Promise<void> {
    const root = this.state.projectRoot;
    const app = this.state.app;
    if (!root || !app) {
      this.post({ type: "error", message: "No Vector2API project is open." });
      return;
    }
    if (transport !== "http3") {
      this.post({ type: "error", message: "The CLI sends HTTP/3 only for now." });
      return;
    }
    const operation = app.operations.find((item) => item.name === draft.operation);
    if (!operation) {
      this.post({ type: "error", message: `${draft.operation} is not an operation of this app.` });
      return;
    }
    const config = vscode.workspace.getConfiguration("vector2api");
    const url = config.get<string>("studio.url", "https://localhost:8443");
    const timeout = config.get<number>("requestTimeoutSeconds", 10);
    if (!isLocalUrl(url)) {
      const choice = await vscode.window.showWarningMessage(`Send this call to ${url}? It is not this computer.`, { modal: true }, "Send");
      if (choice !== "Send") {
        this.post({ type: "notice", message: "Cancelled. Nothing was sent." });
        return;
      }
    }
    let env: NodeJS.ProcessEnv | undefined;
    if (draft.identity) {
      const token = await this.context.secrets.get(`${TOKEN_PREFIX}${draft.identity}`);
      if (token === undefined) {
        this.post({ type: "error", message: `Store a token for ${draft.identity} first (command: Store a token for a Studio identity).` });
        return;
      }
      // The token goes to the CLI through its environment, never on the command line.
      env = { VECTOR_TOKEN: token };
    }
    const ca = config.get<string>("studio.caFile", "");
    let args: string[];
    try {
      args = buildCallArgs({
        operation: draft.operation,
        values: draft.values,
        body: draft.body,
        url,
        ca: ca || undefined,
        timeoutSeconds: timeout,
      });
    } catch (error) {
      this.post({ type: "error", message: (error as Error).message });
      return;
    }
    let outcome: RunResult;
    try {
      outcome = await runCli(args, { cwd: root, env, timeoutMs: (timeout + 10) * 1000 });
    } catch (error) {
      this.post({ type: "error", message: (error as Error).message });
      return;
    }
    if (outcome.timedOut) {
      this.post({ type: "error", message: `No answer within ${timeout} seconds.` });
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
    this.post({
      type: "response",
      operation: answer.operation,
      status: answer.status,
      elapsedMs: answer.elapsed_ms,
      body: answer.body,
    });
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
