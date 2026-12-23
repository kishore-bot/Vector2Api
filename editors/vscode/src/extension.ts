import * as vscode from "vscode";
import { debugDev, exportApi, generateUnit, manageSecrets, output, runInTerminal, storeToken } from "./commands";
import { DevServer } from "./devserver";
import { registerHover } from "./hover";
import { ProblemsReporter } from "./problems";
import { createStatusItem, isProjectFile } from "./project";
import { ProjectState } from "./state";
import { copyCurl, goToOperation, OperationsTree } from "./tree";
import { registerTests } from "./tests";
import { StudioPanel } from "./studio/panel";
import { OperationInfo } from "./core/types";

// Entry point. The extension only wires commands to the CLI and to the editor.
// It holds no framework logic: the `vector` CLI describes the app.

// What activate returns. Only the VS Code tests use it.
export interface ExtensionApi {
  state: ProjectState;
  tree: OperationsTree;
  server: DevServer;
}

export function activate(context: vscode.ExtensionContext): ExtensionApi {
  const state = new ProjectState();
  const problems = new ProblemsReporter(state);
  const tree = new OperationsTree(state);
  const status = createStatusItem();
  const server = new DevServer(state);
  const serverStatus = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left, 49);
  const showServer = () => {
    const now = server.state;
    const icons: Record<string, string> = { stopped: "$(play)", starting: "$(loading~spin)", reloading: "$(sync~spin)", running: "$(circle-filled)", failed: "$(error)" };
    serverStatus.text = now.phase === "stopped" ? "$(play) Run app" : `${icons[now.phase]} app ${now.phase}${now.url ? ` ${now.url.replace(/^https?:\/\//, "")}` : ""}`;
    serverStatus.tooltip = now.phase === "stopped" ? "Vector2API: start the app (vector dev) with live logs" : `${now.command}\n${now.detail}\nClick for the live logs.`;
    serverStatus.command = now.phase === "stopped" ? "vector2api.run" : "vector2api.showLogs";
    if (state.projectRoot) {
      serverStatus.show();
    } else {
      serverStatus.hide();
    }
  };
  const actions = { server, check: () => problems.check() };

  const operationOf = (argument: unknown): OperationInfo | undefined => {
    if (typeof argument === "object" && argument !== null && "operation" in argument) {
      return (argument as { operation: OperationInfo }).operation; // a tree node
    }
    if (typeof argument === "object" && argument !== null && "method" in argument) {
      return argument as OperationInfo; // a tree item's command argument
    }
    return undefined;
  };
  const studioUrl = () => vscode.workspace.getConfiguration("vector2api").get<string>("studio.url", "https://localhost:8443");

  context.subscriptions.push(
    output,
    state,
    server,
    serverStatus,
    server.onState(showServer),
    status,
    problems,
    vscode.window.registerTreeDataProvider("vector2api.operations", tree),
    registerHover(state),
    registerTests(),
    vscode.commands.registerCommand("vector2api.refresh", () => state.reload()),
    vscode.commands.registerCommand("vector2api.run", async () => {
      const problem = await server.start(!StudioPanel.isOpen);
      if (problem) {
        void vscode.window.showErrorMessage(`Vector2API: ${problem}`);
      }
    }),
    vscode.commands.registerCommand("vector2api.stop", () => server.stop()),
    vscode.commands.registerCommand("vector2api.restart", () => server.restart()),
    vscode.commands.registerCommand("vector2api.runInTerminal", () => runInTerminal()),
    vscode.commands.registerCommand("vector2api.showLogs", () => StudioPanel.open(context, state, actions, undefined, "logs")),
    vscode.commands.registerCommand("vector2api.studioSearch", () => StudioPanel.palette()),
    vscode.commands.registerCommand("vector2api.debug", () => debugDev()),
    vscode.commands.registerCommand("vector2api.openStudio", () => StudioPanel.open(context, state, actions)),
    vscode.commands.registerCommand("vector2api.callOperation", (argument: unknown) => {
      const operation = operationOf(argument);
      StudioPanel.open(context, state, actions, operation?.name);
    }),
    vscode.commands.registerCommand("vector2api.goToOperation", (argument: unknown) => {
      const operation = operationOf(argument);
      // Returned, so a caller of the command can wait until the editor shows the line.
      return operation ? goToOperation(state.projectRoot, operation) : undefined;
    }),
    vscode.commands.registerCommand("vector2api.copyCurl", (argument: unknown) => {
      const operation = operationOf(argument);
      return operation ? copyCurl(operation, studioUrl()) : undefined;
    }),
    vscode.commands.registerCommand("vector2api.check", async () => {
      const count = await problems.check();
      void vscode.window.showInformationMessage(count === 0 ? "Vector2API: no problems." : `Vector2API: ${count} problem(s). See the Problems panel.`);
    }),
    vscode.commands.registerCommand("vector2api.generateUnit", () => generateUnit(state)),
    vscode.commands.registerCommand("vector2api.secrets", () => manageSecrets()),
    vscode.commands.registerCommand("vector2api.setToken", () => storeToken(context.secrets)),
    vscode.commands.registerCommand("vector2api.export", () => exportApi()),
    vscode.workspace.onDidSaveTextDocument(async (document) => {
      const root = state.projectRoot;
      if (!root || document.languageId !== "python" || !isProjectFile(root, document.uri.fsPath)) {
        return;
      }
      await state.reload();
      if (vscode.workspace.getConfiguration("vector2api").get<boolean>("checkOnSave", true)) {
        await problems.check();
      }
    }),
    state.onDidChange(() => {
      if (state.projectRoot) {
        status.show();
      } else {
        status.hide();
      }
      showServer();
    }),
  );

  void state.reload();
  return { state, tree, server };
}

export function deactivate(): void {
  // Everything is disposed through context.subscriptions.
}
