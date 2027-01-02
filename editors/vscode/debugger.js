// @ts-check
// Hands the app to the debugger of the extension Python Debugger. When to attach is
// decided by `vector2-studio`.
"use strict";
const vscode = require("vscode");

const DEBUGGER = "ms-python.debugpy";
const folder = () => vscode.workspace.workspaceFolders?.[0];

/** The debugpy that the extension carries, for an app that has none of its own. */
async function packageOf() {
  try {
    const found = vscode.extensions.getExtension(DEBUGGER);
    const api = (await found?.activate()) ?? found?.exports;
    return await api?.debug?.getDebuggerPackagePath?.();
  } catch {
    return undefined;
  }
}

/** F5 is ours only in a project without a launch.json of its own. */
function ownsF5(project) {
  const none = !vscode.workspace.getConfiguration("launch", folder()).get("configurations")?.length;
  vscode.commands.executeCommand("setContext", "vector2.f5", Boolean(project) && none);
}

/** A breakpoint, unless one is there. */
function stopAt(at) {
  const there = vscode.debug.breakpoints.some(
    (one) =>
      one instanceof vscode.SourceBreakpoint &&
      one.location.uri.toString() === at.uri.toString() &&
      one.location.range.start.line === at.range.start.line,
  );
  if (!there) vscode.debug.addBreakpoints([new vscode.SourceBreakpoint(at)]);
}

/** `left` is called with the session when it did not start. */
async function attach({ port, session }, left) {
  if (!vscode.extensions.getExtension(DEBUGGER)) {
    left(session);
    const show = "Show the extension";
    const picked = await vscode.window.showWarningMessage("The debugger needs the extension Python Debugger of Microsoft.", show);
    if (picked) vscode.commands.executeCommand("workbench.extensions.search", DEBUGGER);
    return;
  }
  const connect = { host: "127.0.0.1", port };
  const config = { type: "debugpy", request: "attach", name: "Vector2API", connect, vector2: session };
  const started = await vscode.debug.startDebugging(folder(), config).then(
    (done) => done,
    () => false,
  );
  if (!started) left(session);
}

module.exports = { attach, ownsF5, packageOf, stopAt };
