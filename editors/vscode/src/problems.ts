import * as path from "path";
import * as vscode from "vscode";
import { runCli } from "./cli";
import { buildCheckArgs } from "./core/args";
import { parseCheck } from "./core/parse";
import { CheckReport } from "./core/types";
import { appTarget } from "./project";
import { ProjectState } from "./state";

// Problems from `vector check --json`, shown in the Problems panel.
// Problems without a file (for example an unused secret) go on the app file, line 1.

const COLLECTION = "vector2api";

export class ProblemsReporter {
  private readonly diagnostics = vscode.languages.createDiagnosticCollection(COLLECTION);

  constructor(private readonly state: ProjectState) {}

  async check(): Promise<number> {
    const root = this.state.projectRoot;
    if (!root) {
      void vscode.window.showInformationMessage("Vector2API: no vector.toml in the workspace.");
      return 0;
    }
    const result = await runCli(buildCheckArgs(appTarget()), { cwd: root, timeoutMs: 120_000 });
    let report: CheckReport;
    try {
      report = parseCheck(result.stdout);
    } catch {
      // The app did not load: show the CLI's own message on the app file.
      const message = result.stderr.trim() || "vector check failed";
      this.diagnostics.set(vscode.Uri.file(path.join(root, appTarget())), [this.diagnostic(1, message)]);
      return 1;
    }
    const byFile = new Map<string, vscode.Diagnostic[]>();
    for (const finding of report.findings) {
      const file = finding.file ? (path.isAbsolute(finding.file) ? finding.file : path.join(root, finding.file)) : path.join(root, appTarget());
      const list = byFile.get(file) ?? [];
      list.push(this.diagnostic(finding.line ?? 1, finding.message));
      byFile.set(file, list);
    }
    this.diagnostics.clear();
    for (const [file, list] of byFile) {
      this.diagnostics.set(vscode.Uri.file(file), list);
    }
    return report.findings.length;
  }

  clear(): void {
    this.diagnostics.clear();
  }

  dispose(): void {
    this.diagnostics.dispose();
  }

  private diagnostic(line: number, message: string): vscode.Diagnostic {
    const start = Math.max(0, line - 1);
    const range = new vscode.Range(start, 0, start, 1000);
    const item = new vscode.Diagnostic(range, message, vscode.DiagnosticSeverity.Error);
    item.source = "Vector2API";
    return item;
  }
}
