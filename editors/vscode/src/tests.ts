import * as vscode from "vscode";
import { runCli } from "./cli";
import { findProjectRoot } from "./project";

// Test view hookup: one item that runs the project's own `vector test`.
// Pass or fail comes from the exit code; the output is shown in the test run.

export function registerTests(): vscode.TestController {
  const controller = vscode.tests.createTestController("vector2api.tests", "Vector2API");
  const item = controller.createTestItem("vector2api.project", "Vector2API tests (vector test)");
  controller.items.add(item);
  controller.createRunProfile(
    "Run",
    vscode.TestRunProfileKind.Run,
    async (request) => {
      const run = controller.createTestRun(request);
      run.started(item);
      const root = findProjectRoot();
      if (!root) {
        run.errored(item, new vscode.TestMessage("No vector.toml in the workspace."));
        run.end();
        return;
      }
      const started = Date.now();
      try {
        const result = await runCli(["test"], { cwd: root, timeoutMs: 600_000 });
        run.appendOutput((result.stdout + result.stderr).replace(/\r?\n/g, "\r\n"));
        const duration = Date.now() - started;
        if (result.timedOut) {
          run.errored(item, new vscode.TestMessage("vector test did not finish in 10 minutes."), duration);
        } else if (result.code === 0) {
          run.passed(item, duration);
        } else {
          run.failed(item, new vscode.TestMessage(`vector test exited with code ${result.code}. See the output.`), duration);
        }
      } catch (error) {
        run.errored(item, new vscode.TestMessage((error as Error).message));
      }
      run.end();
    },
    true,
  );
  return controller;
}
