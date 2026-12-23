import * as fs from "fs";
import * as path from "path";
import * as vscode from "vscode";
import { resolveCli, runCli } from "./cli";
import { runArguments } from "./core/devserver";
import { launchConfiguration } from "./core/launch";
import { appTarget, findProjectRoot } from "./project";
import { ProjectState } from "./state";

// Run, debug, generators, secrets and export. Each one calls the CLI; none of them
// keeps its own copy of framework logic.

export const output = vscode.window.createOutputChannel("Vector2API");

const SECRET_NAME = /^[A-Za-z_][A-Za-z0-9_]*\.[A-Za-z_][A-Za-z0-9_]*$/;
const UNIT_NAME = /^[a-z][a-z0-9_]*$/;
// Where `vector export <format>` writes, under docs/ of the project.
const EXPORT_FILES: Record<string, string> = { openapi: "openapi.json", postman: "postman.json", bruno: "bruno" };
export const FLAVORS = ["dev", "uat", "release"] as const;
export const TOKEN_PREFIX = "vector2api.token.";

function requireRoot(): string | undefined {
  const root = findProjectRoot();
  if (!root) {
    void vscode.window.showWarningMessage("Vector2API: no vector.toml in the workspace.");
  }
  return root;
}

// `vector dev` (`vector run --flavor dev` on Windows) in a plain terminal that the extension does not watch. Run app (the extension owns
// the process and shows live logs in Studio) is the usual way; this one is for a terminal of your own.
export function runInTerminal(): void {
  const root = requireRoot();
  if (!root) {
    return;
  }
  const terminal = vscode.window.createTerminal({
    name: "Vector2API dev",
    cwd: root,
    shellPath: resolveCli(root),
    shellArgs: runArguments(process.platform, appTarget()).args, // `vector dev` cannot run on Windows
  });
  terminal.show();
}

// The project's own interpreter, so debugpy runs the same Python as the CLI.
function venvPython(root: string): string | undefined {
  const candidate =
    process.platform === "win32"
      ? path.join(root, ".venv", "Scripts", "python.exe")
      : path.join(root, ".venv", "bin", "python");
  return fs.existsSync(candidate) ? candidate : undefined;
}

export const LAUNCH_NAME = "Vector2API: dev";
const DEBUGPY = "ms-python.debugpy";

// Adds the debugpy launch configuration for `vector dev` to the folder's launch settings, once.
// VS Code's own settings API writes .vscode/launch.json, so its comments stay as they are.
export async function addLaunchConfiguration(root: string): Promise<string | undefined> {
  const bin = resolveCli(root);
  if (!path.isAbsolute(bin)) {
    return "Debugging needs the path of the vector CLI. Create .venv in the project, or set vector2api.cliPath.";
  }
  const folder = vscode.workspace.workspaceFolders?.find((item) => item.uri.fsPath === root);
  if (!folder) {
    return "The project is not a folder of this workspace.";
  }
  const launch = vscode.workspace.getConfiguration("launch", folder.uri);
  const configurations = launch.get<Array<{ name?: string }>>("configurations", []);
  if (!configurations.some((item) => item.name === LAUNCH_NAME)) {
    await launch.update(
      "configurations",
      [...configurations, launchConfiguration(LAUNCH_NAME, bin, venvPython(root), appTarget())],
      vscode.ConfigurationTarget.WorkspaceFolder,
    );
  }
  return undefined;
}

// Adds the launch configuration, then starts it. Needs debugpy in the project's .venv and the
// Python Debugger extension. The extension installs neither.
export async function debugDev(): Promise<void> {
  const root = requireRoot();
  if (!root) {
    return;
  }
  const problem = await addLaunchConfiguration(root);
  if (problem) {
    void vscode.window.showErrorMessage(problem);
    return;
  }
  if (!vscode.extensions.getExtension(DEBUGPY)) {
    void vscode.window.showWarningMessage(
      `Added "${LAUNCH_NAME}" to .vscode/launch.json. To start it, install the Python Debugger extension (${DEBUGPY}) and debugpy in .venv.`,
    );
    return;
  }
  const folder = vscode.workspace.workspaceFolders?.find((item) => item.uri.fsPath === root);
  await vscode.debug.startDebugging(folder, LAUNCH_NAME);
}

export async function generateUnit(state: ProjectState): Promise<void> {
  const root = requireRoot();
  if (!root) {
    return;
  }
  const name = await vscode.window.showInputBox({
    prompt: "Unit name in lower case, for example orders",
    validateInput: (value) => (UNIT_NAME.test(value) ? undefined : "Use lower case letters, digits and _, starting with a letter"),
  });
  if (!name) {
    return;
  }
  const result = await runCli(["g", "unit", name], { cwd: root });
  output.appendLine(result.stdout + result.stderr);
  if (result.code !== 0) {
    void vscode.window.showErrorMessage(`vector g unit failed. See the Vector2API output.`);
    output.show(true);
    return;
  }
  void vscode.window.showInformationMessage(`Made unit ${name}. Add it to app.py, then reload the operations.`);
  await state.reload();
}

export async function exportApi(): Promise<void> {
  const root = requireRoot();
  if (!root) {
    return;
  }
  const format = await vscode.window.showQuickPick(["openapi", "postman", "bruno"], {
    placeHolder: "Export format",
  });
  if (!format) {
    return;
  }
  const result = await runCli(["export", format, appTarget()], { cwd: root, timeoutMs: 120_000 });
  output.appendLine((result.stdout + result.stderr).trim());
  if (result.code !== 0) {
    output.show(true);
    void vscode.window.showErrorMessage(`vector export ${format} failed. See the Vector2API output.`);
    return;
  }
  const written = path.join(root, "docs", EXPORT_FILES[format]);
  const choice = await vscode.window.showInformationMessage(`Exported ${format} to docs/${EXPORT_FILES[format]}.`, "Open");
  if (choice === "Open" && fs.existsSync(written) && fs.statSync(written).isFile()) {
    await vscode.window.showTextDocument(vscode.Uri.file(written));
  } else if (choice === "Open") {
    await vscode.commands.executeCommand("revealInExplorer", vscode.Uri.file(written));
  }
}

// Secrets: names and set or remove only. Values are typed into a hidden box and sent
// on standard input, so they never appear in an argument list or in the output.
export async function manageSecrets(): Promise<void> {
  const root = requireRoot();
  if (!root) {
    return;
  }
  const flavor = await vscode.window.showQuickPick([...FLAVORS], { placeHolder: "Flavor" });
  if (!flavor) {
    return;
  }
  const action = await vscode.window.showQuickPick(
    [
      { label: "$(add) Set a secret", value: "set" },
      { label: "$(trash) Remove a secret", value: "remove" },
      { label: "$(list-unordered) Show the stored names", value: "list" },
    ],
    { placeHolder: `Secrets of ${flavor}` },
  );
  if (!action) {
    return;
  }
  if (action.value === "list") {
    const listed = await runCli(["secrets", "list", "--flavor", flavor, "--app", appTarget()], { cwd: root });
    if (listed.code !== 0) {
      output.appendLine(listed.stderr.trim());
      output.show(true);
      void vscode.window.showErrorMessage(`Could not list the secrets of ${flavor}. See the Vector2API output.`);
      return;
    }
    const names = listed.stdout.trim();
    void vscode.window.showInformationMessage(names === "" ? `No secrets stored for ${flavor}.` : `Stored for ${flavor}: ${names.split("\n").join(", ")}`);
    return;
  }
  const name = await vscode.window.showInputBox({
    prompt: "Secret name, section.field, for example shop.api_key",
    validateInput: (value) => (SECRET_NAME.test(value) ? undefined : "Use section.field"),
  });
  if (!name) {
    return;
  }
  if (action.value === "remove") {
    const removed = await runCli(["secrets", "remove", name, "--flavor", flavor, "--app", appTarget()], { cwd: root });
    if (removed.code !== 0) {
      output.appendLine(removed.stderr.trim());
      output.show(true);
      void vscode.window.showErrorMessage("Could not remove the secret. See the Vector2API output.");
      return;
    }
    void vscode.window.showInformationMessage(`Removed ${name} for ${flavor}.`);
    return;
  }
  const value = await vscode.window.showInputBox({
    prompt: `Value of ${name} for ${flavor}. It is hidden and never shown again.`,
    password: true,
    ignoreFocusOut: true,
  });
  if (!value) {
    return;
  }
  const stored = await runCli(["secrets", "set", name, "--flavor", flavor, "--app", appTarget()], {
    cwd: root,
    input: value,
  });
  void vscode.window.showInformationMessage(stored.code === 0 ? `Stored ${name} for ${flavor}.` : "Could not store the secret. See the Vector2API output.");
  if (stored.code !== 0) {
    output.appendLine(stored.stderr.trim());
    output.show(true);
  }
}

// A token for one "Call as" identity. It goes to VS Code's secret storage only.
export async function storeToken(secrets: vscode.SecretStorage): Promise<void> {
  const identities = vscode.workspace.getConfiguration("vector2api").get<Array<{ name: string }>>("studio.identities", []);
  let name: string | undefined;
  if (identities.length > 0) {
    name = await vscode.window.showQuickPick(identities.map((item) => item.name), { placeHolder: "Identity" });
  } else {
    name = await vscode.window.showInputBox({ prompt: "Identity name, for example ana" });
  }
  if (!name) {
    return;
  }
  const token = await vscode.window.showInputBox({ prompt: `Token of ${name}. Stored in VS Code secret storage.`, password: true, ignoreFocusOut: true });
  if (!token) {
    return;
  }
  await secrets.store(`${TOKEN_PREFIX}${name}`, token);
  if (!identities.some((item) => item.name === name)) {
    // Studio's "Call as" lists only the identities of the setting, so the new name goes there too.
    await vscode.workspace
      .getConfiguration("vector2api")
      .update("studio.identities", [...identities, { name }], vscode.ConfigurationTarget.Workspace);
  }
  void vscode.window.showInformationMessage(`Stored the token of ${name}.`);
}
