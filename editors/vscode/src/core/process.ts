// Long-running child processes the extension owns: the app server (`vector dev`) and the Pulse feed
// (`vector pulse --follow`). No "vscode" import, so they are tested against the real CLI in WSL.
// No shell: the program and its arguments go to the system as they are.

import { ChildProcess, spawn } from "child_process";
import { StringDecoder } from "string_decoder";
import { LineSplitter } from "./logs";
import { PulseFrame, parseFrame } from "./metrics";

export type Stream = "stdout" | "stderr";

export interface StartOptions {
  bin: string;
  args: string[];
  cwd: string;
  env?: NodeJS.ProcessEnv;
}

// Unbuffered Python, so an app's print() shows at once and not when 8 KB have piled up; no colors.
export function childEnv(extra?: NodeJS.ProcessEnv): NodeJS.ProcessEnv {
  return { ...process.env, ...(extra ?? {}), PYTHONUNBUFFERED: "1", NO_COLOR: "1", PYTHONIOENCODING: "utf-8" };
}

export class OwnedProcess {
  private child: ChildProcess | undefined;
  private stopping: Promise<void> | undefined;

  constructor(
    private readonly onLine: (text: string, stream: Stream) => void,
    private readonly onExit: (code: number | null, signal: string | null, error: string) => void,
    private readonly graceMs = 4000,
  ) {}

  get running(): boolean {
    return this.child !== undefined;
  }

  get pid(): number | null {
    return this.child?.pid ?? null;
  }

  start(options: StartOptions): void {
    if (this.child) {
      throw new Error("It is running already.");
    }
    const child = spawn(options.bin, options.args, {
      cwd: options.cwd,
      env: childEnv(options.env),
      shell: false,
      windowsHide: true,
      stdio: ["pipe", "pipe", "pipe"],
    });
    this.child = child;
    for (const stream of ["stdout", "stderr"] as const) {
      const decoder = new StringDecoder("utf8");
      const splitter = new LineSplitter();
      const source = child[stream];
      source?.on("data", (chunk: Buffer) => {
        for (const line of splitter.push(decoder.write(chunk))) {
          this.onLine(line, stream);
        }
      });
      source?.on("end", () => {
        for (const line of splitter.push(decoder.end())) {
          this.onLine(line, stream);
        }
        for (const line of splitter.flush()) {
          this.onLine(line, stream);
        }
      });
    }
    child.stdin?.on("error", () => undefined);
    let reported = false;
    const done = (code: number | null, signal: string | null, error: string) => {
      if (reported) {
        return;
      }
      reported = true;
      if (this.child === child) {
        this.child = undefined;
      }
      this.onExit(code, signal, error);
    };
    child.on("error", (error: NodeJS.ErrnoException) => {
      const text = error.code === "ENOENT" || error.code === "EACCES"
        ? `Cannot run ${options.bin} (${error.code}).`
        : error.message;
      done(null, null, text);
    });
    // "close" comes after the pipes have ended, so the last lines are read first.
    child.on("close", (code, signal) => done(code, signal, ""));
  }

  // Text for the program's standard input, for example the answer to a breakpoint() prompt.
  write(text: string): void {
    this.child?.stdin?.write(text);
  }

  // Asks the program to stop (SIGTERM: `vector dev` then stops its app gently), and kills it when it
  // has not ended after the grace time.
  stop(): Promise<void> {
    const child = this.child;
    if (!child) {
      return Promise.resolve();
    }
    this.stopping ??= new Promise<void>((resolve) => {
      const timer = setTimeout(() => {
        if (child.exitCode === null && child.signalCode === null) {
          child.kill("SIGKILL");
        }
      }, this.graceMs);
      child.once("close", () => {
        clearTimeout(timer);
        this.stopping = undefined;
        resolve();
      });
      child.kill("SIGTERM");
    });
    return this.stopping;
  }
}

// `vector pulse --follow`, one JSON frame a line. Starts again after a crash, a few seconds later,
// unless it was stopped or the CLI is too old to know --follow.
export class PulseFollower {
  private readonly process: OwnedProcess;
  private wanted = false;
  private options: StartOptions | undefined;
  private timer: ReturnType<typeof setTimeout> | undefined;
  private errorText = "";
  private restarting = false;

  constructor(
    private readonly onFrame: (frame: PulseFrame) => void,
    private readonly onProblem: (text: string) => void,
    private readonly restartMs = 3000,
  ) {
    this.process = new OwnedProcess(
      (line, stream) => {
        if (stream === "stdout") {
          const frame = parseFrame(line);
          if (frame) {
            this.onFrame(frame);
          }
        } else if (line.trim() !== "") {
          this.errorText = line.trim();
        }
      },
      (code, _signal, error) => this.exited(code, error),
      1000,
    );
  }

  get running(): boolean {
    return this.process.running;
  }

  /** Runs the feed. Called again with another CLI or folder (Pick vector CLI...), it restarts on that one. */
  start(options: StartOptions): void {
    const changed =
      this.options !== undefined &&
      (this.options.bin !== options.bin || this.options.cwd !== options.cwd || this.options.args.join("\0") !== options.args.join("\0"));
    this.options = options;
    this.wanted = true;
    if (changed && this.process.running) {
      this.restarting = true;
      void this.process.stop().then(() => {
        this.restarting = false;
        if (this.wanted && !this.process.running && this.timer === undefined) {
          this.launch();
        }
      });
      return;
    }
    if (!this.process.running && this.timer === undefined && !this.restarting) {
      this.launch();
    }
  }

  stop(): Promise<void> {
    this.wanted = false;
    if (this.timer !== undefined) {
      clearTimeout(this.timer);
      this.timer = undefined;
    }
    return this.process.stop();
  }

  private launch(): void {
    if (!this.options) {
      return;
    }
    this.errorText = "";
    try {
      this.process.start(this.options);
    } catch (error) {
      this.onProblem((error as Error).message);
    }
  }

  private exited(code: number | null, error: string): void {
    if (!this.wanted || this.restarting) {
      return;
    }
    if (/unrecognized arguments: --follow|invalid choice/.test(this.errorText)) {
      this.wanted = false;
      this.onProblem("This vector CLI has no `pulse --follow`. Update Vector2API in .venv for live request logs and metrics.");
      return;
    }
    if (error !== "") {
      this.wanted = false;
      this.onProblem(error);
      return;
    }
    this.onProblem(this.errorText !== "" ? `Pulse feed stopped: ${this.errorText}` : `Pulse feed stopped (code ${code ?? "?"}). Trying again.`);
    this.timer = setTimeout(() => {
      this.timer = undefined;
      if (this.wanted) {
        this.launch();
      }
    }, this.restartMs);
  }
}
