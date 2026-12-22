import * as vscode from "vscode";
import { runCli } from "./cli";
import { buildExplainArgs } from "./core/args";
import { parseExplain } from "./core/parse";
import { AppInfo } from "./core/types";
import { appTarget, findProjectRoot, setProjectContext } from "./project";

// The app as the CLI describes it. Loaded with `vector explain app.py --json`
// and reloaded on refresh and after a Python file is saved.
export class ProjectState {
  private info: AppInfo | undefined;
  private root: string | undefined;
  private readonly changed = new vscode.EventEmitter<void>();
  readonly onDidChange = this.changed.event;

  dispose(): void {
    this.changed.dispose();
  }

  get projectRoot(): string | undefined {
    return this.root;
  }

  get app(): AppInfo | undefined {
    return this.info;
  }

  async reload(): Promise<void> {
    this.root = findProjectRoot();
    setProjectContext(this.root !== undefined);
    if (this.root === undefined) {
      this.info = undefined;
      this.changed.fire();
      return;
    }
    try {
      const result = await runCli(buildExplainArgs(appTarget()), { cwd: this.root, timeoutMs: 30_000 });
      this.info = result.code === 0 ? parseExplain(result.stdout) : undefined;
      if (result.code !== 0) {
        void vscode.window.showWarningMessage(
          `Vector2API could not read the app: ${result.stderr.trim().split("\n").pop() ?? "unknown error"}`,
        );
      }
    } catch (error) {
      this.info = undefined;
      void vscode.window.showWarningMessage(`Vector2API: ${(error as Error).message}`);
    }
    this.changed.fire();
  }
}
