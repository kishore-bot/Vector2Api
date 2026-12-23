import * as path from "path";
import * as vscode from "vscode";
import { curlCommand } from "./core/args";
import { runsIn } from "./core/native";
import { OperationInfo, UnitInfo } from "./core/types";
import { ProjectState } from "./state";

// Operations view: units, then their operations. Click an operation to go to its code.

type Node = { kind: "unit"; unit: UnitInfo } | { kind: "operation"; operation: OperationInfo };

export class OperationsTree implements vscode.TreeDataProvider<Node> {
  private readonly changed = new vscode.EventEmitter<Node | undefined>();
  readonly onDidChangeTreeData = this.changed.event;

  constructor(private readonly state: ProjectState) {
    state.onDidChange(() => this.changed.fire(undefined));
  }

  getTreeItem(node: Node): vscode.TreeItem {
    if (node.kind === "unit") {
      const item = new vscode.TreeItem(node.unit.name, vscode.TreeItemCollapsibleState.Expanded);
      item.iconPath = new vscode.ThemeIcon("symbol-class");
      item.contextValue = "unit";
      return item;
    }
    const op = node.operation;
    const item = new vscode.TreeItem(`${op.method} ${op.path}`, vscode.TreeItemCollapsibleState.None);
    const runs = runsIn(op);
    item.description = `${op.name.split(".").pop() ?? op.name}  ${op.access}${runs.rust ? "  · Rust" : ""}`;
    item.tooltip = new vscode.MarkdownString(
      [
        `**${op.name}**`,
        `${op.method} \`${op.path}\``,
        `Access: ${op.access}`,
        op.transaction ? `Transaction: ${op.transaction}` : "",
        op.cache ? `Cache: ${op.cache.ttl_seconds}s` : "",
        op.streams ? "Streams: yes" : "",
        runs.reason,
      ]
        .filter((line) => line !== "")
        .join("\n\n"),
    );
    item.iconPath = new vscode.ThemeIcon(op.streams ? "broadcast" : runs.rust ? "zap" : "symbol-method");
    item.contextValue = "operation";
    item.command = { command: "vector2api.goToOperation", title: "Go to code", arguments: [op] };
    return item;
  }

  getChildren(node?: Node): Node[] {
    const app = this.state.app;
    if (!app) {
      return [];
    }
    if (node === undefined) {
      return app.units.map((unit): Node => ({ kind: "unit", unit }));
    }
    if (node.kind === "unit") {
      return app.operations
        .filter((operation) => operation.unit === node.unit.name)
        .map((operation): Node => ({ kind: "operation", operation }));
    }
    return [];
  }
}

export async function goToOperation(root: string | undefined, operation: OperationInfo): Promise<void> {
  if (!operation.source || !root) {
    void vscode.window.showInformationMessage(`No source location is known for ${operation.name}.`);
    return;
  }
  // The CLI prints paths relative to the project, or absolute when they lie outside it.
  const file = vscode.Uri.file(
    path.isAbsolute(operation.source.file) ? operation.source.file : path.join(root, operation.source.file),
  );
  const document = await vscode.workspace.openTextDocument(file);
  const line = Math.max(0, operation.source.line - 1);
  const editor = await vscode.window.showTextDocument(document, { preview: true });
  const position = new vscode.Position(line, 0);
  editor.selection = new vscode.Selection(position, position);
  editor.revealRange(new vscode.Range(position, position), vscode.TextEditorRevealType.InCenter);
}

export async function copyCurl(operation: OperationInfo, url: string): Promise<void> {
  const text = curlCommand({
    method: operation.method,
    url,
    path: operation.path,
    body: operation.params.body ? "{}" : null,
    token: operation.access !== "public",
  });
  await vscode.env.clipboard.writeText(text);
  void vscode.window.showInformationMessage("Copied as curl. Replace the {placeholders} first.");
}
