import * as fs from "fs";
import * as path from "path";
import * as vscode from "vscode";
import { CliMissingError, runCli } from "./cli";
import { buildExplainArgs } from "./core/args";
import { declaredLine } from "./core/locate";
import { parseExplain } from "./core/parse";
import { AppInfo } from "./core/types";
import { appTarget, findProjectRoot, setProjectContext } from "./project";

// The app as the CLI describes it. Loaded with `vector explain app.py --json`
// and reloaded on refresh and after a Python file is saved.
export class ProjectState {
  private info: AppInfo | undefined;
  private root: string | undefined;
  private problem: string | undefined;
  private detail = ""; // the whole stderr of the last failed load, for "Show output"
  private kind: "cli-missing" | "load" | undefined;
  private toldMissing = false;
  private generation = 0;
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

  // Why the last reload failed, or undefined when it worked. The app above is then the last one
  // that loaded, so a save with a typo does not empty the views.
  get loadProblem(): string | undefined {
    return this.problem;
  }

  // What kind of problem: the CLI did not start at all, or the app did not load.
  get problemKind(): "cli-missing" | "load" | undefined {
    return this.kind;
  }

  // Everything the CLI printed when the last load failed: the traceback, not only its last line.
  get problemDetail(): string {
    return this.detail;
  }

  // Counts the reloads that worked, so a cache built from the app knows when it is old.
  get version(): number {
    return this.generation;
  }

  async reload(): Promise<void> {
    const root = findProjectRoot();
    if (root !== this.root) {
      this.info = undefined; // another project: the old app must not show
    }
    this.root = root;
    setProjectContext(this.root !== undefined);
    if (this.root === undefined) {
      this.info = undefined;
      this.problem = undefined;
      this.kind = undefined;
      this.changed.fire();
      return;
    }
    try {
      const result = await runCli(buildExplainArgs(appTarget()), { cwd: this.root, timeoutMs: 30_000 });
      if (result.code === 0) {
        this.info = withDeclaredSources(parseExplain(result.stdout), this.root);
        this.problem = undefined;
        this.detail = "";
        this.kind = undefined;
        this.generation += 1;
      } else {
        this.problem = result.stderr.trim().split("\n").pop() ?? "unknown error";
        this.detail = result.stderr.trim();
        this.kind = "load";
        void vscode.window.showWarningMessage(`Vector2API could not read the app: ${this.problem}`);
      }
    } catch (error) {
      this.problem = (error as Error).message;
      this.detail = this.problem;
      this.kind = error instanceof CliMissingError ? "cli-missing" : "load";
      // A missing CLI shows as the setup card in Studio. Say it once here, not after every save.
      if (this.kind !== "cli-missing" || !this.toldMissing) {
        this.toldMissing ||= this.kind === "cli-missing";
        void vscode.window
          .showWarningMessage(`Vector2API: ${this.problem}`, "Open Vector Studio")
          .then((choice) => (choice ? vscode.commands.executeCommand("vector2api.openStudio") : undefined));
      }
    }
    this.changed.fire();
  }
}

// A declared route (`one = query(Order).get()`) has no method, so the CLI gives no source. Find its
// line in the file of its unit, so Go to code and the hover work for it too.
export function withDeclaredSources(info: AppInfo, root: string): AppInfo {
  const texts = new Map<string, string | null>();
  for (const operation of info.operations) {
    if (operation.source !== null) {
      continue;
    }
    const unit = info.units.find((item) => item.name === operation.unit);
    if (!unit?.source) {
      continue;
    }
    const file = path.isAbsolute(unit.source.file) ? unit.source.file : path.join(root, unit.source.file);
    if (!texts.has(file)) {
      try {
        texts.set(file, fs.readFileSync(file, "utf8"));
      } catch {
        texts.set(file, null);
      }
    }
    const text = texts.get(file);
    const member = operation.name.slice(operation.name.lastIndexOf(".") + 1);
    const line = text ? declaredLine(text, operation.unit, member, unit.source.line) : undefined;
    if (line !== undefined) {
      operation.source = { file: unit.source.file, line };
    }
  }
  return info;
}
