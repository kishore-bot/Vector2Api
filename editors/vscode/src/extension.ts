import * as vscode from "vscode";
import { debugDev, exportApi, generateUnit, manageSecrets, output, runDev, storeToken } from "./commands";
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

export function activate(context: vscode.ExtensionContext): void {
  const state = new ProjectState();
  const problems = new ProblemsReporter(state);
  const tree = new OperationsTree(state);
  const status = createStatusItem();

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
    status,
    problems,
    vscode.window.registerTreeDataProvider("vector2api.operations", tree),
    registerHover(state),
    registerTests(),
    vscode.commands.registerCommand("vector2api.refresh", () => state.reload()),
    vscode.commands.registerCommand("vector2api.run", () => runDev()),
    vscode.commands.registerCommand("vector2api.debug", () => debugDev()),
    vscode.commands.registerCommand("vector2api.openStudio", () => StudioPanel.open(context, state)),
    vscode.commands.registerCommand("vector2api.callOperation", (argument: unknown) => {
      const operation = operationOf(argument);
      StudioPanel.open(context, state, operation?.name);
    }),
    vscode.commands.registerCommand("vector2api.goToOperation", (argument: unknown) => {
      const operation = operationOf(argument);
      if (operation) {
        void goToOperation(state.projectRoot, operation);
      }
    }),
    vscode.commands.registerCommand("vector2api.copyCurl", (argument: unknown) => {
      const operation = operationOf(argument);
      if (operation) {
        copyCurl(operation, studioUrl());
      }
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
    }),
  );

  void state.reload();
}

export function deactivate(): void {
  // Everything is disposed through context.subscriptions.
}
