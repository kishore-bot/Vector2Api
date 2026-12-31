// @ts-check
// Starts `vector2-studio` and passes messages between it and VS Code. All rules
// and all logic are in that program; there is nothing to decide here.
"use strict";
const vscode = require("vscode");
const { spawn } = require("node:child_process");
const { randomBytes } = require("node:crypto");
const path = require("node:path");
const { attach, ownsF5, packageOf, stopAt } = require("./debugger");
const { apply, range } = require("./edits");

const SELECTOR = [{ scheme: "file", language: "python" }];
const COMMANDS = [
  ...["run", "debug", "stop", "restart", "check", "refresh", "setup", "explain", "curl", "call", "goto", "format"],
  ...["suggestion.show", "suggestion.fix", "suggestion.ignore"],
];
let server;

/** One running `vector2-studio` and its `Content-Length` framing. */
class Server {
  constructor(binary, onMessage, onEnd, onError) {
    this.waiting = new Map();
    this.lastId = 0;
    this.buffer = Buffer.alloc(0);
    this.ended = false;
    this.child = spawn(binary, [], { stdio: ["pipe", "pipe", "pipe"], windowsHide: true });
    const end = (why) => {
      if (this.ended) return;
      this.ended = true;
      for (const done of this.waiting.values()) done(null);
      this.waiting.clear();
      onEnd(why);
    };
    this.child.on("error", (error) => end(error.message));
    this.child.on("exit", () => end(""));
    this.child.stdin.on("error", () => {});
    this.child.stderr.on("data", (data) => onError(String(data)));
    this.child.stdout.on("data", (data) => this.read(data, onMessage));
  }

  read(data, onMessage) {
    this.buffer = Buffer.concat([this.buffer, data]);
    for (;;) {
      const head = this.buffer.indexOf("\r\n\r\n");
      const found = head < 0 ? null : /Content-Length: (\d+)/.exec(this.buffer.toString("ascii", 0, head));
      const end = found ? head + 4 + Number(found[1]) : Infinity;
      if (this.buffer.length < end) return;
      const message = JSON.parse(this.buffer.toString("utf8", head + 4, end));
      this.buffer = this.buffer.subarray(end);
      if (message.method) onMessage(message);
      else {
        this.waiting.get(message.id)?.(message.result);
        this.waiting.delete(message.id);
      }
    }
  }

  send(message) {
    if (this.ended) return;
    const body = Buffer.from(JSON.stringify({ jsonrpc: "2.0", ...message }));
    this.child.stdin.write(`Content-Length: ${body.length}\r\n\r\n`);
    this.child.stdin.write(body);
  }

  notify(method, params) {
    this.send({ method, params });
  }

  request(method, params) {
    if (this.ended) return Promise.resolve(null);
    const id = ++this.lastId;
    return new Promise((done) => {
      this.waiting.set(id, done);
      this.send({ id, method, params });
    });
  }

  /** The end of its input stops the program and all it runs. */
  stop() {
    this.notify("exit", null);
    this.child.stdin.end();
    setTimeout(() => this.child.kill(), 15000).unref();
  }
}

const location = (l) => new vscode.Location(vscode.Uri.parse(l.uri), range(l.range));
const textDocument = (document) => ({ uri: document.uri.toString() });
const at = (document, position) => ({ textDocument: textDocument(document), position });
const synced = (document) =>
  document.uri.scheme === "file" && (document.languageId === "python" || document.fileName.endsWith(".toml"));

/** @param {vscode.ExtensionContext} context */
function activate(context) {
  const binary = path.join(context.extensionPath, "bin", `vector2-studio${process.platform === "win32" ? ".exe" : ""}`);
  const channels = new Map();
  const channel = (name) => {
    let found = channels.get(name);
    if (!found) channels.set(name, (found = vscode.window.createOutputChannel(`Vector2API ${name}`)));
    return found;
  };
  const diagnostics = vscode.languages.createDiagnosticCollection("vector2");
  const lensesChanged = new vscode.EventEmitter();
  const status = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left);
  let panel;
  // The tab that a new page opens on, once its script runs.
  let wanted;
  let side;

  // Identities: the names are kept for the workspace, the tokens in the secret storage.
  const identities = () => context.workspaceState.get("identities", []);
  const secretKey = (name) => `token ${vscode.workspace.workspaceFolders?.[0]?.uri} ${name}`;
  const settings = () => {
    const config = vscode.workspace.getConfiguration("vector2api", vscode.workspace.workspaceFolders?.[0]);
    return { target: config.get("target"), flavor: config.get("flavor"), url: config.get("url"), identities: identities() };
  };

  // The key of the AI: in the secret storage, handed to the program on its
  // standard input, never in a file, a setting or a command line. Key and address
  // are kept as one secret; the program sends the key to that address only.
  const aiKey = () => `ai key ${vscode.workspace.workspaceFolders?.[0]?.uri}`;
  const aiHeld = () => `ai key and address ${vscode.workspace.workspaceFolders?.[0]?.uri}`;
  const forgetAi = async () => {
    await context.secrets.delete(aiHeld());
    await context.secrets.delete(aiKey());
  };
  async function connectAi() {
    const title = "Connect an AI";
    const ignoreFocusOut = true;
    const say = (text) => vscode.window.showInformationMessage(text);
    const makers = (await server?.request("v2/ai/makers", {})) ?? [];
    const picked = await vscode.window.showQuickPick(
      [
        ...makers.map((maker) => ({ label: maker.label, detail: maker.detail, maker })),
        { label: "Only a new key", detail: "vector.toml stays as it is.", maker: undefined },
        { label: "Remove the key", detail: "vector.toml stays as it is.", maker: null },
      ],
      { title, ignoreFocusOut, matchOnDetail: true },
    );
    if (!picked) return;
    const { maker } = picked;
    if (maker === null) {
      await forgetAi();
      return say("The key is removed.");
    }
    let files = [];
    let address = "";
    if (maker) {
      const model = maker.ready ? "" : await vscode.window.showInputBox({
        title: maker.label,
        prompt: "The name of the model",
        value: maker.model,
        ignoreFocusOut,
        validateInput: (text) => (text.trim() ? undefined : "Name a model"),
      });
      if (!model && !maker.ready) return;
      const chosen = await server?.request("v2/ai/choose", { maker: maker.id, model });
      if (!chosen?.files) return vscode.window.showWarningMessage(chosen?.error ?? "Vector Studio does not answer.");
      ({ files, address } = chosen);
    }
    let key = "";
    if (!maker || maker.keys) {
      if (!maker) {
        const known = await server?.request("v2/ai/address", {});
        if (!known?.address) return vscode.window.showWarningMessage(known?.error ?? "Vector Studio does not answer.");
        address = known.address;
      }
      const where = (maker ? ` It is made at ${maker.keys}.` : "") + ` It is sent only to ${address}`;
      const typed = await vscode.window.showInputBox({ title: maker?.label ?? title, prompt: `The key.${where}`, password: true, ignoreFocusOut });
      if (!typed?.trim()) return;
      key = typed.trim();
    }
    // The old key goes first: it must never reach the new maker.
    if (maker) await forgetAi();
    if (files.length && !(await apply({ label: title, files }))) {
      return vscode.window.showWarningMessage("vector.toml has changed. Save it, then connect again.");
    }
    if (key) {
      await context.secrets.store(aiHeld(), JSON.stringify({ key, address }));
      // A key that was stored without an address.
      await context.secrets.delete(aiKey());
    }
    server?.notify("v2/ai/connected", {});
    say(key ? "Connected. The key is kept by VS Code." : "Connected.");
  }

  const nonce = () => randomBytes(16).toString("hex");

  // The side panel: the program makes its HTML, a click is one of our commands.
  const home = {
    async resolveWebviewView(view) {
      side = view;
      view.webview.options = { enableScripts: true, localResourceRoots: [] };
      view.onDidDispose(() => side === view && (side = undefined));
      view.webview.onDidReceiveMessage(({ command, value, tab, file, line }) => {
        if (tab !== undefined) return openStudio(tab);
        if (COMMANDS.includes(command)) return vscode.commands.executeCommand(`vector2.${command}`, value);
        const target = file && vscode.Uri.parse(file);
        if (target?.scheme !== "file") return;
        const at = new vscode.Position(Math.max(0, line - 1), 0);
        return vscode.window.showTextDocument(target, { selection: new vscode.Range(at, at) });
      });
      await showSide();
    },
  };
  let badge;
  async function showSide() {
    const opened = await server?.request("v2/side/open", { nonce: nonce() });
    if (!side || !opened) return;
    side.webview.html = opened.html;
    side.badge = badge;
  }

  async function openStudio(tab) {
    const name = typeof tab === "string" && tab ? tab : undefined;
    if (panel) {
      panel.reveal();
      if (name) panel.webview.postMessage({ tab: name });
      return;
    }
    wanted = name;
    panel = vscode.window.createWebviewPanel("vector2.studio", "Vector Studio", vscode.ViewColumn.Active, {
      enableScripts: true,
      retainContextWhenHidden: true,
      localResourceRoots: [],
    });
    panel.onDidDispose(() => {
      panel = undefined;
      server?.notify("v2/studio/event", { type: "tab", name: "" });
    });
    panel.webview.onDidReceiveMessage(async (message) => {
      // Neither a token nor a key is ever taken from the page.
      const { token: _, key: __, address: ___, identity, ...event } = message;
      if (event.type === "ready") return wanted && panel?.webview.postMessage({ tab: wanted });
      if (event.type === "ai_connect") return connectAi();
      if (event.type === "ai_ask" || event.type === "chat_ask") {
        // An old key goes without an address: the program then asks to connect again.
        const held = await context.secrets.get(aiHeld());
        Object.assign(event, held ? JSON.parse(held) : { key: await context.secrets.get(aiKey()) });
      }
      if (event.type === "send" && identities().includes(identity)) {
        event.token = await context.secrets.get(secretKey(identity));
      }
      server.notify("v2/studio/event", event);
    });
    const opened = await server.request("v2/studio/open", { nonce: nonce() });
    if (panel && opened) panel.webview.html = opened.html;
  }

  const debuggerLeft = (session) => server?.notify("v2/debug/ended", { session });

  const effects = {
    breakpoint: (effect) => stopAt(location(effect.location)),
    debug: (effect) => attach(effect, debuggerLeft),
    studio: () => openStudio(),
    goto: ({ location: found }) => {
      const target = location(found);
      return vscode.window.showTextDocument(target.uri, { selection: target.range });
    },
    explain: ({ text }) => {
      channel("explain").replace(text);
      channel("explain").show(true);
    },
    clipboard: async ({ text, message }) => {
      await vscode.env.clipboard.writeText(text);
      return vscode.window.showInformationMessage(message);
    },
    terminal: ({ folder, text }) => {
      const terminal = vscode.window.createTerminal({ name: "Vector2API", cwd: folder });
      terminal.show();
      terminal.sendText(text, false);
    },
  };

  const notified = {
    "v2/log": ({ channel: name, line }) => channel(name).appendLine(line),
    "v2/effect": (effect) => effects[effect.kind]?.(effect),
    "v2/studio/patch": (patch) => panel?.webview.postMessage(patch),
    "v2/state": (next) => {
      badge = next.badge ?? undefined;
      if (side) side.badge = badge;
      side?.webview.postMessage({ side: next.side });
      status.text = `$(${next.app.running ? "debug-start" : "circle-outline"}) Vector2API ${next.flavor}`;
      status.tooltip = [next.version, next.app.url].filter(Boolean).join("\n");
      status.command = "vector2.studio";
      ownsF5(next.project);
      if (next.project) status.show();
      else status.hide();
    },
    "textDocument/publishDiagnostics": ({ uri, diagnostics: found }) => {
      diagnostics.set(
        vscode.Uri.parse(uri),
        found.map((d) => {
          const made = new vscode.Diagnostic(range(d.range), d.message, d.severity - 1);
          made.source = d.source;
          made.code = d.code || undefined;
          return made;
        }),
      );
    },
    "window/showMessage": ({ message }) => vscode.window.showWarningMessage(message),
  };

  const asked = {
    "window/showMessageRequest": async ({ message, actions }) => {
      const titles = actions.map((action) => action.title);
      const title = await vscode.window.showWarningMessage(message, { modal: true }, ...titles);
      return title ? { title } : null;
    },
    "workspace/codeLens/refresh": async () => (lensesChanged.fire(undefined), null),
    "v2/apply": apply,
    "v2/input": ({ title, prompt }) => vscode.window.showInputBox({ title, prompt, ignoreFocusOut: true }),
  };

  async function onMessage({ id, method, params }) {
    if (id === undefined) notified[method]?.(params);
    else server.send({ id, result: (await asked[method]?.(params)) ?? null });
  }

  const open = (document) => {
    if (synced(document)) {
      const item = { ...textDocument(document), languageId: document.languageId, version: document.version, text: document.getText() };
      server.notify("textDocument/didOpen", { textDocument: item });
    }
  };

  function start() {
    // What a server that was replaced still says is not for the editor.
    const heard = (message) => server === started && onMessage(message);
    const started = new Server(binary, heard, ended, (text) => channel("log").append(text));
    server = started;
    const folders = vscode.workspace.workspaceFolders ?? [];
    started
      .request("initialize", {
        processId: process.pid,
        capabilities: {},
        workspaceFolders: folders.map((folder) => ({ uri: folder.uri.toString(), name: folder.name })),
        initializationOptions: settings(),
      })
      .then((result) => {
        if (!result) return;
        vscode.workspace.textDocuments.forEach(open);
        started.notify("initialized", {});
        showSide();
        packageOf().then((path) => path && server?.notify("v2/debug/package", { path }));
      });

    function ended(why) {
      if (server !== started) return;
      diagnostics.clear();
      const text = why ? `vector2-studio cannot run: ${why}` : "vector2-studio stopped.";
      badge = undefined;
      if (side) [side.badge, side.webview.html] = [undefined, "vector2-studio stopped."];
      vscode.window.showErrorMessage(text, "Start again").then((choice) => choice && server === started && start());
    }
  }

  async function setToken() {
    const added = "A new identity...";
    let name = await vscode.window.showQuickPick([...identities(), added], { title: "Token for which identity?" });
    if (name === added) name = (await vscode.window.showInputBox({ title: "Name of the identity" }))?.trim();
    if (!name) return;
    const token = await vscode.window.showInputBox({ title: `Token of ${name}`, password: true, ignoreFocusOut: true });
    if (!token) return;
    await context.secrets.store(secretKey(name), token);
    await context.workspaceState.update("identities", [...new Set([...identities(), name])]);
    server.notify("v2/settings", settings());
  }

  async function removeToken() {
    const name = await vscode.window.showQuickPick(identities(), { title: "Remove the token of" });
    if (!name) return;
    await context.secrets.delete(secretKey(name));
    await context.workspaceState.update("identities", identities().filter((other) => other !== name));
    server.notify("v2/settings", settings());
  }

  const formatted = async (document, save) => {
    const found = await server.request("textDocument/formatting", { textDocument: textDocument(document), save });
    return found?.map((edit) => vscode.TextEdit.replace(range(edit.range), edit.newText));
  };

  const providers = [
    vscode.languages.registerDocumentFormattingEditProvider(SELECTOR, { provideDocumentFormattingEdits: (document) => formatted(document, false) }),
    vscode.workspace.onWillSaveTextDocument((event) => {
      const { document } = event;
      const on = vscode.workspace.getConfiguration("vector2api", document).get("formatOnSave");
      // Not on auto save after a delay: the text would move while it is typed.
      const paused = event.reason === vscode.TextDocumentSaveReason.AfterDelay;
      if (on && !paused && synced(document) && document.languageId === "python") {
        event.waitUntil(formatted(document, true).then((edits) => edits ?? []));
      }
    }),
    vscode.languages.registerCodeLensProvider(SELECTOR, {
      onDidChangeCodeLenses: lensesChanged.event,
      provideCodeLenses: async (document) => {
        const found = await server.request("textDocument/codeLens", { textDocument: textDocument(document) });
        return found?.map((lens) => new vscode.CodeLens(range(lens.range), lens.command));
      },
    }),
    vscode.languages.registerHoverProvider(SELECTOR, {
      provideHover: async (document, position) => {
        const found = await server.request("textDocument/hover", at(document, position));
        // Not trusted: no text of a project can run a command.
        return found && new vscode.Hover(new vscode.MarkdownString(found.contents.value));
      },
    }),
    vscode.languages.registerDefinitionProvider(SELECTOR, {
      provideDefinition: async (document, position) =>
        (await server.request("textDocument/definition", at(document, position)))?.map(location),
    }),
    vscode.languages.registerReferenceProvider(SELECTOR, {
      provideReferences: async (document, position) =>
        (await server.request("textDocument/references", at(document, position)))?.map(location),
    }),
    vscode.languages.registerCodeActionsProvider(SELECTOR, {
      provideCodeActions: async (document, selected) => {
        // A Range would be written as a list, so its two ends are named.
        const lines = { start: selected.start, end: selected.end };
        const found = await server.request("textDocument/codeAction", { textDocument: textDocument(document), range: lines });
        return found?.map((action) => {
          const made = new vscode.CodeAction(action.title, vscode.CodeActionKind.QuickFix);
          made.edit = new vscode.WorkspaceEdit();
          for (const [uri, edits] of Object.entries(action.edit.changes)) {
            for (const edit of edits) made.edit.replace(vscode.Uri.parse(uri), range(edit.range), edit.newText);
          }
          return made;
        });
      },
    }),
  ];

  context.subscriptions.push(
    ...providers,
    diagnostics,
    status,
    lensesChanged,
    vscode.window.registerWebviewViewProvider("vector2api.home", home),
    { dispose: () => [...channels.values()].forEach((one) => one.dispose()) },
    vscode.commands.registerCommand("vector2.studio", () => openStudio()),
    vscode.commands.registerCommand("vector2.focusFilter", () => panel?.webview.postMessage({ focus: "filter" })),
    vscode.commands.registerCommand("vector2.setToken", setToken),
    vscode.commands.registerCommand("vector2.removeToken", removeToken),
    vscode.commands.registerCommand("vector2.connectAi", connectAi),
    ...COMMANDS.map((name) =>
      vscode.commands.registerCommand(`vector2.${name}`, (argument) =>
        server.request("workspace/executeCommand", { command: `vector2.${name}`, arguments: [argument] }),
      ),
    ),
    vscode.debug.onDidTerminateDebugSession(({ configuration }) => configuration.vector2 && debuggerLeft(configuration.vector2)),
    vscode.workspace.onDidOpenTextDocument(open),
    vscode.workspace.onDidChangeTextDocument(({ document }) => {
      if (synced(document)) {
        server.notify("textDocument/didChange", { textDocument: textDocument(document), contentChanges: [{ text: document.getText() }] });
      }
    }),
    vscode.workspace.onDidSaveTextDocument((document) => {
      if (synced(document)) server.notify("textDocument/didSave", { textDocument: textDocument(document) });
    }),
    vscode.workspace.onDidCloseTextDocument((document) => {
      if (synced(document)) server.notify("textDocument/didClose", { textDocument: textDocument(document) });
    }),
    vscode.workspace.onDidChangeConfiguration((change) => {
      if (change.affectsConfiguration("vector2api")) server.notify("v2/settings", settings());
    }),
    vscode.workspace.onDidChangeWorkspaceFolders(() => {
      const old = server;
      // Its marks go now: when it has ended, the new one already has its place.
      diagnostics.clear();
      start();
      old.stop();
    }),
  );
  start();
}

function deactivate() {
  const old = server;
  server = undefined;
  old?.stop();
}

module.exports = { activate, deactivate };
