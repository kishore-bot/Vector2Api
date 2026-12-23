import * as fs from "fs";
import * as path from "path";
import * as vscode from "vscode";
import { resolveCli } from "./cli";
import { ServerState, exited, readLine, runArguments, stoppedState } from "./core/devserver";
import { LevelReader, LogBuffer, LogLevel, LogLine, LogSource, requestLine } from "./core/logs";
import { MetricsWindow, PulseFrame, Strip } from "./core/metrics";
import { OwnedProcess, PulseFollower } from "./core/process";
import { PulseRecord } from "./core/types";
import { appTarget } from "./project";
import { ProjectState } from "./state";

// The app server that Run starts. The extension owns the process, so Studio can show its output
// as live logs; a terminal named "Vector2API server" shows the same output (with level colors),
// and Ctrl+C there stops it. While Studio is open or the server runs, `vector pulse --follow`
// adds one log line per request and the numbers of the live strip.

const FLUSH_MS = 100;
const KEPT_RECORDS = 500;
const COLORS: Record<LogLevel, string> = { error: "\x1b[31m", warn: "\x1b[33m", info: "", debug: "\x1b[90m" };

export class DevServer implements vscode.Disposable {
  private current: ServerState = stoppedState();
  private readonly logs = new LogBuffer();
  private readonly metrics = new MetricsWindow();
  private readonly records = new Map<string, PulseRecord>();
  private readonly levels = new LevelReader();
  private readonly server: OwnedProcess;
  private readonly follower: PulseFollower;
  private pending: LogLine[] = [];
  private flushTimer: ReturnType<typeof setTimeout> | undefined;
  private watchers = 0;
  private lastProblem = "";
  private terminal: vscode.Terminal | undefined;
  private readonly terminalOut = new vscode.EventEmitter<string>();
  private readonly stateChanged = new vscode.EventEmitter<ServerState>();
  private readonly linesAdded = new vscode.EventEmitter<LogLine[]>();
  private readonly stripChanged = new vscode.EventEmitter<Strip>();
  private readonly cleared = new vscode.EventEmitter<void>();
  readonly onState = this.stateChanged.event;
  readonly onLines = this.linesAdded.event;
  readonly onStrip = this.stripChanged.event;
  readonly onClear = this.cleared.event;
  private readonly disposables: vscode.Disposable[] = [];

  constructor(private readonly project: ProjectState) {
    this.server = new OwnedProcess(
      (text, stream) => this.serverLine(text, stream),
      (code, signal, error) => {
        if (error !== "") {
          this.add("error", "studio", error);
        }
        this.setState(exited(this.current, code, signal));
        this.add(this.current.phase === "failed" ? "error" : "info", "studio", this.current.detail);
        this.updateFollower();
      },
    );
    this.follower = new PulseFollower(
      (frame) => this.frame(frame),
      (problem) => {
        if (problem !== this.lastProblem) {
          this.lastProblem = problem;
          this.add("warn", "studio", problem);
        }
      },
    );
    this.disposables.push(
      // A new CLI (Pick vector CLI..., a new .venv) or a reload: start the Pulse feed again if it gave up.
      project.onDidChange(() => this.updateFollower()),
      this.terminalOut,
      this.stateChanged,
      this.linesAdded,
      this.stripChanged,
      this.cleared,
      vscode.window.onDidCloseTerminal((closed) => {
        if (closed === this.terminal) {
          this.terminal = undefined;
          void this.stop(); // closing its terminal stops the server, as with any terminal
        }
      }),
    );
  }

  get state(): ServerState {
    return this.current;
  }

  get lines(): LogLine[] {
    return this.logs.all();
  }

  get strip(): Strip {
    return this.metrics.strip();
  }

  // Where Pulse records are kept: only on Linux (WSL on Windows).
  get pulseNote(): string {
    return process.platform === "win32"
      ? "Pulse keeps its records on Linux only. Open the project in WSL for request logs and live numbers."
      : "";
  }

  record(ref: string): PulseRecord | undefined {
    return this.records.get(ref);
  }

  async start(reveal: boolean): Promise<string | undefined> {
    const root = this.project.projectRoot;
    if (!root) {
      return "No vector.toml in the workspace.";
    }
    if (this.server.running) {
      this.showTerminal(reveal);
      return undefined;
    }
    const bin = resolveCli(root);
    if (path.isAbsolute(bin) && !fs.existsSync(bin)) {
      return `No vector CLI at ${bin}. Set vector2api.cliPath or create .venv.`;
    }
    const run = runArguments(process.platform, appTarget());
    const command = `vector ${run.args.join(" ")}`;
    this.setState({
      phase: "starting",
      url: "",
      command,
      flavor: run.flavor,
      detail: run.reloads ? "Starting. It starts again after each saved change." : "Starting (no reload on Windows: run it in WSL for that).",
      pid: null,
      since: Date.now(),
      owned: true,
    });
    this.add("info", "studio", `$ ${command}`);
    try {
      this.server.start({ bin, args: run.args, cwd: root });
    } catch (error) {
      this.setState(stoppedState((error as Error).message));
      return (error as Error).message;
    }
    this.setState({ ...this.current, pid: this.server.pid });
    this.showTerminal(reveal);
    this.updateFollower();
    return undefined;
  }

  async stop(): Promise<void> {
    if (!this.server.running) {
      return;
    }
    this.setState({ ...this.current, detail: "Stopping…" });
    await this.server.stop();
  }

  async restart(): Promise<void> {
    await this.stop();
    await this.start(false);
  }

  clear(): void {
    this.logs.clear();
    this.records.clear();
    this.pending = [];
    this.cleared.fire();
  }

  // Studio says when it is open: the Pulse feed runs while it is, even for a server started elsewhere.
  watch(on: boolean): void {
    this.watchers = Math.max(0, this.watchers + (on ? 1 : -1));
    this.updateFollower();
  }

  // A line from the extension itself, such as the output of a Check or a native build.
  note(level: LogLevel, text: string): void {
    this.add(level, "studio", text);
  }

  dispose(): void {
    void this.follower.stop();
    void this.server.stop();
    if (this.flushTimer !== undefined) {
      clearTimeout(this.flushTimer);
    }
    this.terminal?.dispose();
    while (this.disposables.length > 0) {
      this.disposables.pop()?.dispose();
    }
  }

  private updateFollower(): void {
    const root = this.project.projectRoot;
    const wanted = root !== undefined && process.platform !== "win32" && (this.watchers > 0 || this.server.running);
    if (wanted && root) {
      this.follower.start({ bin: resolveCli(root), args: ["pulse", "--follow"], cwd: root });
    } else {
      void this.follower.stop();
      this.metrics.clear();
      this.stripChanged.fire(this.metrics.strip());
    }
  }

  private frame(frame: PulseFrame): void {
    this.metrics.add(frame);
    if (frame.notice !== "" && frame.notice !== "busy" && frame.notice !== this.lastProblem) {
      this.lastProblem = frame.notice;
      this.add("warn", "studio", frame.notice);
    }
    const owners = (this.project.app?.operations ?? []).map((item) => ({
      name: item.name,
      unit: item.unit,
      method: item.method,
      path: item.path,
    }));
    for (const record of frame.records) {
      const line = requestLine(record, owners);
      if (line.ref) {
        this.records.set(line.ref, record);
        if (this.records.size > KEPT_RECORDS) {
          this.records.delete(this.records.keys().next().value as string);
        }
      }
      this.push(line);
    }
    this.stripChanged.fire(this.metrics.strip());
  }

  private serverLine(text: string, stream: "stdout" | "stderr"): void {
    const next = readLine(this.current, text);
    if (next !== this.current) {
      this.setState(next);
    }
    this.add(this.levels.level(text, stream), "server", text);
  }

  private add(level: LogLevel, source: LogSource, text: string): void {
    this.push({ level, source, text });
  }

  private push(line: Omit<LogLine, "seq" | "at">): void {
    const full = this.logs.add({ ...line, at: Date.now() });
    this.pending.push(full);
    if (this.terminal) {
      const color = COLORS[full.level];
      this.terminalOut.fire(`${color}${full.text.replace(/\n/g, "\r\n")}${color === "" ? "" : "\x1b[0m"}\r\n`);
    }
    // Lines go to Studio in batches, so a chatty app does not flood the page with messages.
    this.flushTimer ??= setTimeout(() => {
      this.flushTimer = undefined;
      const batch = this.pending;
      this.pending = [];
      if (batch.length > 0) {
        this.linesAdded.fire(batch);
      }
    }, FLUSH_MS);
  }

  private setState(state: ServerState): void {
    this.current = state;
    this.stateChanged.fire(state);
  }

  private showTerminal(reveal: boolean): void {
    if (!this.terminal) {
      const pty: vscode.Pseudoterminal = {
        onDidWrite: this.terminalOut.event,
        open: () => {
          // What came before the terminal opened.
          for (const line of this.logs.all().slice(-200)) {
            this.terminalOut.fire(`${COLORS[line.level]}${line.text}${COLORS[line.level] === "" ? "" : "\x1b[0m"}\r\n`);
          }
        },
        close: () => undefined,
        handleInput: (data) => {
          if (data === "\x03") {
            this.terminalOut.fire("^C\r\n");
            void this.stop();
            return;
          }
          // Typed text goes to the app, for example to answer breakpoint(). Echo it, as a terminal does.
          this.terminalOut.fire(data.replace(/\r/g, "\r\n"));
          this.server.write(data.replace(/\r/g, "\n"));
        },
      };
      this.terminal = vscode.window.createTerminal({ name: "Vector2API server", pty, iconPath: new vscode.ThemeIcon("server-process") });
    }
    if (reveal) {
      this.terminal.show(true);
    }
  }
}
