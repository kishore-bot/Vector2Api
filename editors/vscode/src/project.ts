import * as fs from "fs";
import * as path from "path";
import * as vscode from "vscode";

// A Vector2API project is a workspace folder with vector.toml at its top.

export function findProjectRoot(): string | undefined {
  const folders = vscode.workspace.workspaceFolders ?? [];
  const found = folders.find((folder) => fs.existsSync(path.join(folder.uri.fsPath, "vector.toml")));
  return found?.uri.fsPath;
}

export function appTarget(): string {
  return "app.py";
}

export function isProjectFile(root: string, file: string): boolean {
  const relative = path.relative(root, file);
  return relative !== "" && !relative.startsWith("..") && !path.isAbsolute(relative);
}

// Keeps the "Operations" view and the status bar in step with the project.
export function setProjectContext(isProject: boolean): void {
  void vscode.commands.executeCommand("setContext", "vector2api.isProject", isProject);
}

export function createStatusItem(): vscode.StatusBarItem {
  const item = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left, 50);
  item.text = "$(symbol-method) Vector2API";
  item.tooltip = "Vector2API: check the project";
  item.command = "vector2api.check";
  return item;
}
