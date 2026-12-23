import * as vscode from "vscode";
import { operationAt } from "./core/locate";
import { runsIn } from "./core/native";
import { OperationInfo } from "./core/types";
import { ProjectState } from "./state";

// Hover over an operation's decorator or method line: the control map from `vector explain`.

export function explainMarkdown(operation: OperationInfo): vscode.MarkdownString {
  const lines = [
    `**${operation.name}**  \`${operation.method} ${operation.path}\``,
    "",
    `- Access: ${operation.access}`,
    `- Transaction: ${operation.transaction ?? "none"}`,
    `- Middleware: ${operation.middleware.join(", ") || "none"}`,
    `- Cache: ${operation.cache ? `TTL ${operation.cache.ttl_seconds}s, tags ${operation.cache.tags.join(", ") || "none"}` : "none"}`,
    `- MCP: ${operation.mcp ? "on" : "off"}`,
    `- Runs in: ${runsIn(operation).reason}`,
  ];
  const rules = Object.entries(operation.rules);
  if (rules.length > 0) {
    lines.push("", "Rules:", ...rules.map(([name, rule]) => `- ${name} = ${JSON.stringify(rule.value)} (${rule.from})`));
  }
  const injected = Object.entries(operation.injected);
  if (injected.length > 0) {
    lines.push("", "Injected:", ...injected.map(([name, found]) => `- ${name}: ${found.provides} from ${found.from}`));
  }
  const markdown = new vscode.MarkdownString(lines.join("\n"));
  markdown.isTrusted = false;
  return markdown;
}

export function registerHover(state: ProjectState): vscode.Disposable {
  return vscode.languages.registerHoverProvider(
    { language: "python", scheme: "file" },
    {
      provideHover(document, position) {
        const root = state.projectRoot;
        const app = state.app;
        if (!root || !app) {
          return undefined;
        }
        const operation = operationAt(app.operations, root, document.uri.fsPath, position.line + 1);
        return operation ? new vscode.Hover(explainMarkdown(operation)) : undefined;
      },
    },
  );
}
