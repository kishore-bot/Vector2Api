// @ts-check
// Starts `vector2-studio` and passes messages between it and VS Code. All rules
// and all logic are in that program; there is nothing to decide here.
"use strict";
const vscode = require("vscode");
const { spawn } = require("node:child_process");
const { randomBytes } = require("node:crypto");
const path = require("node:path");
const { apply, range } = require("./edits");

const SELECTOR = [{ scheme: "file", language: "python" }];
const COMMANDS = [
  ...["run", "stop", "restart", "check", "refresh", "setup", "explain", "curl", "call", "goto", "format"],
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
  const treeChanged = new vscode.EventEmitter();
  const status = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left);
  let state = { tree: [], suggestions: [] };
  let panel;

  const item = (node) => {
    const collapsed = node.children.length ? vscode.TreeItemCollapsibleState.Expanded : 0;
    const made = new vscode.TreeItem(node.label, collapsed);
    made.description = node.detail;
    made.tooltip = node.tooltip;
    made.iconPath = new vscode.ThemeIcon(node.icon);
    made.contextValue = node.context ?? (node.route ? "route" : "");
    if (node.file) {
      const line = Math.max(0, node.line - 1);
      const selection = new vscode.Range(line, 0, line, 0);
      made.command = { command: "vscode.open", title: "Open", arguments: [vscode.Uri.parse(node.file), { selection }] };
    }
    return made;
  };
  const view = (id, key) =>
    vscode.window.createTreeView(id, {
      treeDataProvider: {
        onDidChangeTreeData: treeChanged.event,
        getChildren: (node) => (node ? node.children : state[key]),
        getTreeItem: item,
      },
    });
  const tree = view("vector2api.app", "tree");
  const suggestions = view("vector2api.suggestions", "suggestions");

  // Identities: the names are kept for the workspace, the tokens in the secret storage.
  const identities = () => context.workspaceState.get("identities", []);
  const secretKey = (name) => `token ${vscode.workspace.workspaceFolders?.[0]?.uri} ${name}`;
  const settings = () => {
    const config = vscode.workspace.getConfiguration("vector2api", vscode.workspace.workspaceFolders?.[0]);
    return { target: config.get("target"), flavor: config.get("flavor"), url: config.get("url"), identities: identities() };
  };

  // The key of the AI: in the secret storage, handed to the program on its
  // standard input, never in a file, a setting or a command line.
  const aiKey = () => `ai key ${vscode.workspace.workspaceFolders?.[0]?.uri}`;
  async function connectAi() {
    const key = await vscode.window.showInputBox({
      title: "Connect an AI",
      prompt: "The key of your AI. Empty removes it. Provider and model are in [advisor] of vector.toml.",
      password: true,
      ignoreFocusOut: true,
    });
    if (key === undefined) return;
    if (key.trim()) await context.secrets.store(aiKey(), key.trim());
    else await context.secrets.delete(aiKey());
    vscode.window.showInformationMessage(key.trim() ? "The key is kept by VS Code." : "The key is removed.");
  }

  async function openStudio() {
    if (panel) return panel.reveal();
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
      const { token: _, key: __, identity, ...event } = message;
      if (event.type === "ai_connect") return connectAi();
      if (event.type === "ai_ask" || event.type === "chat_ask") event.key = await context.secrets.get(aiKey());
      if (event.type === "send" && identities().includes(identity)) {
        event.token = await context.secrets.get(secretKey(identity));
      }
      server.notify("v2/studio/event", event);
    });
    const opened = await server.request("v2/studio/open", { nonce: randomBytes(16).toString("hex") });
    if (panel && opened) panel.webview.html = opened.html;
  }

  const effects = {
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
      state = next;
      tree.message = next.message ?? undefined;
      suggestions.message = next.note ?? undefined;
      suggestions.badge = next.badge ?? undefined;
      vscode.commands.executeCommand("setContext", "vector2.noFormat", next.noFormat);
      vscode.commands.executeCommand("setContext", "vector2.running", next.app.running);
      status.text = `$(${next.app.running ? "debug-start" : "circle-outline"}) Vector2API ${next.flavor}`;
      status.tooltip = [next.version, next.app.url].filter(Boolean).join("\n");
      status.command = "vector2.studio";
      if (next.project) status.show();
      else status.hide();
      treeChanged.fire(undefined);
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
    const started = new Server(binary, onMessage, ended, (text) => channel("log").append(text));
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
      });

    function ended(why) {
      if (server !== started) return;
      diagnostics.clear();
      tree.message = "vector2-studio stopped.";
      state = { tree: [], suggestions: [] };
      suggestions.message = tree.message;
      suggestions.badge = undefined;
      treeChanged.fire(undefined);
      const text = why ? `vector2-studio cannot run: ${why}` : "vector2-studio stopped.";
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
    tree,
    suggestions,
    status,
    lensesChanged,
    treeChanged,
    { dispose: () => [...channels.values()].forEach((one) => one.dispose()) },
    vscode.commands.registerCommand("vector2.studio", openStudio),
    vscode.commands.registerCommand("vector2.focusFilter", () => panel?.webview.postMessage({ focus: "filter" })),
    vscode.commands.registerCommand("vector2.setToken", setToken),
    vscode.commands.registerCommand("vector2.removeToken", removeToken),
    vscode.commands.registerCommand("vector2.connectAi", connectAi),
    ...COMMANDS.map((name) =>
      vscode.commands.registerCommand(`vector2.${name}`, (argument) =>
        // From the tree the argument is its node, from a lens the value itself.
        server.request("workspace/executeCommand", {
          command: `vector2.${name}`,
          arguments: [argument?.route ?? argument?.suggestion ?? argument],
        }),
      ),
    ),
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
