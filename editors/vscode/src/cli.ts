import { ChildProcess, spawn } from "child_process";
import * as fs from "fs";
import * as path from "path";
import * as vscode from "vscode";

// Runs the `vector` CLI. No shell is used: arguments go to the program as they are.
// The extension never installs anything; it only runs the CLI that is already there.

const MAX_OUTPUT_BYTES = 4 * 1024 * 1024;
const DEFAULT_TIMEOUT_MS = 60_000;

export interface RunOptions {
  cwd: string;
  env?: NodeJS.ProcessEnv;
  input?: string; // written to standard input, for `vector secrets set`
  timeoutMs?: number;
}

// The CLI could not start at all: Studio shows its setup card instead of a plain error.
export class CliMissingError extends Error {
  readonly kind = "cli-missing";
}

export interface RunResult {
  code: number;
  stdout: string;
  stderr: string;
  timedOut: boolean;
}

// The CLI to run: the setting, then the project's .venv, then `vector` on the PATH.
export function resolveCli(root: string): string {
  const configured = vscode.workspace.getConfiguration("vector2api").get<string>("cliPath", "").trim();
  if (configured !== "") {
    return configured;
  }
  const venv =
    process.platform === "win32"
      ? path.join(root, ".venv", "Scripts", "vector.exe")
      : path.join(root, ".venv", "bin", "vector");
  return fs.existsSync(venv) ? venv : "vector";
}

export function runCli(args: string[], options: RunOptions): Promise<RunResult> {
  const bin = resolveCli(options.cwd);
  return new Promise<RunResult>((resolve, reject) => {
    let child: ChildProcess;
    try {
      child = spawn(bin, args, {
        cwd: options.cwd,
        env: { ...process.env, ...(options.env ?? {}) },
        shell: false,
        windowsHide: true,
        stdio: ["pipe", "pipe", "pipe"],
      });
    } catch (error) {
      reject(new Error(String(error)));
      return;
    }
    const out: Buffer[] = [];
    const err: Buffer[] = [];
    let size = 0;
    let timedOut = false;
    let settled = false;

    const finish = (action: () => void) => {
      if (!settled) {
        settled = true;
        clearTimeout(timer);
        action();
      }
    };
    const timer = setTimeout(() => {
      timedOut = true;
      child.kill();
    }, options.timeoutMs ?? DEFAULT_TIMEOUT_MS);

    const collect = (chunks: Buffer[]) => (chunk: Buffer) => {
      size += chunk.length;
      if (size > MAX_OUTPUT_BYTES) {
        child.kill();
        finish(() => reject(new Error("The CLI printed more than 4 MB. Stopped.")));
        return;
      }
      chunks.push(chunk);
    };
    child.stdout?.on("data", collect(out));
    child.stderr?.on("data", collect(err));
    child.on("error", (error: NodeJS.ErrnoException) => {
      if (error.code === "ENOENT" || error.code === "EACCES") {
        const hint = `Cannot find the vector CLI (${bin}). Create .venv in the project, or set vector2api.cliPath.`;
        finish(() => reject(new CliMissingError(hint)));
        return;
      }
      finish(() => reject(new Error(error.message)));
    });
    child.on("close", (code) => {
      finish(() =>
        resolve({
          code: code ?? -1,
          stdout: Buffer.concat(out).toString("utf8"),
          stderr: Buffer.concat(err).toString("utf8"),
          timedOut,
        }),
      );
    });
    child.stdin?.on("error", () => undefined); // the CLI may exit before it reads the input
    child.stdin?.end(options.input ?? "");
  });
}
