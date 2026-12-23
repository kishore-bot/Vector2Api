// The live logs of Vector Studio: lines of the server's output and one line per request from
// Pulse. Pure, so it is unit tested and the page bundles it. Nothing here builds markup: the page
// puts each piece into a node with textContent.

import type { PulseRecord } from "./types";

export type LogLevel = "error" | "warn" | "info" | "debug";
export type LogSource = "server" | "request" | "studio";
export const LEVELS: LogLevel[] = ["error", "warn", "info", "debug"];

// Kept lines, in the host and in the page. Older lines drop off, so memory stays bounded.
export const MAX_LINES = 5000;
// One line longer than this is cut: an app that prints a huge blob must not freeze the page.
export const MAX_LINE_CHARS = 4000;

export interface LogLine {
  seq: number; // grows by one per line, so the page can tell new lines from old
  at: number; // when the line arrived, ms since 1970. Pulse records have no time of their own
  level: LogLevel;
  source: LogSource;
  text: string;
  // Request lines only:
  ref?: string; // the Pulse record key, to open the record in Studio
  route?: string;
  status?: number | null;
  ms?: number;
  unit?: string; // when only one unit has this route
  operation?: string; // when only one operation has this route
  method?: string; // when only one operation has this route; Pulse keeps no method
}

const ANSI = /\x1b\[[0-?]*[ -/]*[@-~]|\x1b\][^\x07]*(?:\x07|\x1b\\)|\x1b[@-Z\\-_]/g;

export function stripAnsi(text: string): string {
  return text.replace(ANSI, "");
}

// Splits a stream of text into lines. A line may come in two chunks, and a chunk may end in the
// middle of "\r\n". A line with no end stays until more text comes or flush().
export class LineSplitter {
  private rest = "";

  push(chunk: string): string[] {
    const text = this.rest + chunk;
    const parts = text.split(/\r?\n/);
    this.rest = parts.pop() ?? "";
    if (this.rest.length > MAX_LINE_CHARS * 4) {
      // A "line" this long without an end is not a line. Hand it over in pieces.
      parts.push(this.rest);
      this.rest = "";
    }
    return parts.map(clean);
  }

  flush(): string[] {
    const rest = this.rest;
    this.rest = "";
    return rest === "" ? [] : [clean(rest)];
  }
}

function clean(line: string): string {
  // A progress bar rewrites its line with \r: keep what was written last.
  const last = stripAnsi(line).split("\r").filter((part) => part !== "").pop() ?? "";
  return last.length > MAX_LINE_CHARS ? `${last.slice(0, MAX_LINE_CHARS)} …(cut)` : last;
}

const ERROR_START = /^(error:|traceback \(most recent call last\)|critical\b|fatal\b|\[?error\]?\b|panicked at)/i;
const ERROR_LINE = /^([A-Za-z_][\w.]*(Error|Exception|Exit|Interrupt)\b|[\w.]+Error:)/;
const WARN_START = /^(warning\b|warn\b|\[?warn(ing)?\]?\b|note:|deprecat)/i;
const DEBUG_START = /^(debug\b|\[?debug\]?\b|trace\b)/i;
const LOGGING = /^(DEBUG|INFO|WARNING|ERROR|CRITICAL):/;

// Gives each server line a level. Python tracebacks span many lines: every line of one is an error,
// up to and with the line that names the exception. Standard error without a mark is a warning,
// because Python's own warnings and the logging module print there with no level word.
export class LevelReader {
  private inTraceback = false;

  level(text: string, stream: "stdout" | "stderr"): LogLevel {
    const trimmed = text.trim();
    if (/^Traceback \(most recent call last\)/.test(trimmed)) {
      this.inTraceback = true;
      return "error";
    }
    if (this.inTraceback) {
      if (/^\s/.test(text) || trimmed === "" || trimmed.startsWith("^") || trimmed.startsWith("~")) {
        return "error";
      }
      if (/^(During handling|The above exception)/.test(trimmed)) {
        return "error";
      }
      this.inTraceback = false; // the line with the exception ends it
      return "error";
    }
    const logging = LOGGING.exec(trimmed);
    if (logging) {
      return ({ DEBUG: "debug", INFO: "info", WARNING: "warn", ERROR: "error", CRITICAL: "error" } as const)[
        logging[1] as "DEBUG" | "INFO" | "WARNING" | "ERROR" | "CRITICAL"
      ];
    }
    if (ERROR_START.test(trimmed) || ERROR_LINE.test(trimmed)) {
      return "error";
    }
    if (WARN_START.test(trimmed)) {
      return "warn";
    }
    if (DEBUG_START.test(trimmed)) {
      return "debug";
    }
    return stream === "stderr" ? "warn" : "info";
  }
}

export interface RouteOwner {
  name: string;
  unit: string;
  method: string;
  path: string;
}

// One request line from a Pulse record. Pulse keeps the route but not the method, so the method,
// operation and unit are given only when one operation of the app has that route.
export function requestLine(record: PulseRecord, owners: RouteOwner[]): Omit<LogLine, "seq" | "at"> {
  const route = record.route ?? "(no route)";
  const candidates = owners.filter((owner) => owner.path === record.route);
  const units = new Set(candidates.map((owner) => owner.unit));
  const one = candidates.length === 1 ? candidates[0] : undefined;
  const ms = record.duration_ns / 1e6;
  const status = record.status;
  let level: LogLevel = "info";
  if (record.outcome !== "completed" || (status !== null && status >= 500)) {
    level = "error";
  } else if (status !== null && status >= 400) {
    level = "warn";
  }
  const method = one?.method ?? (candidates.length > 1 ? candidates.map((owner) => owner.method).join("|") : "");
  const outcome = record.outcome === "completed" ? "" : `  ${record.outcome}`;
  const text = `${status ?? "---"} ${method === "" ? "" : `${method} `}${route}  ${ms.toFixed(2)} ms${outcome}`;
  return {
    level,
    source: "request",
    text,
    ref: `${record.session}:${record.sequence}:${record.id}`,
    route: record.route ?? undefined,
    status,
    ms,
    unit: units.size === 1 ? [...units][0] : undefined,
    operation: one?.name,
    method: one?.method,
  };
}

// The lines a page or the host keeps: the newest MAX_LINES. Trims in steps, so a busy stream does not
// copy the whole list for every line.
export class LogBuffer {
  private lines: LogLine[] = [];
  private next = 1;

  constructor(private readonly cap = MAX_LINES) {}

  add(line: Omit<LogLine, "seq">): LogLine {
    const full = { ...line, seq: this.next++ } as LogLine;
    this.lines.push(full);
    if (this.lines.length > this.cap + Math.max(1, Math.floor(this.cap / 10))) {
      this.lines = this.lines.slice(this.lines.length - this.cap);
    }
    return full;
  }

  // Lines that come with their own seq (the page gets them from the host).
  take(lines: LogLine[]): void {
    this.lines.push(...lines);
    if (this.lines.length > this.cap) {
      this.lines = this.lines.slice(this.lines.length - this.cap);
    }
  }

  all(): LogLine[] {
    return this.lines.length > this.cap ? this.lines.slice(this.lines.length - this.cap) : this.lines.slice();
  }

  get size(): number {
    return Math.min(this.lines.length, this.cap);
  }

  clear(): void {
    this.lines = [];
  }
}

export interface Search {
  ok: boolean;
  problem: string; // why a regular expression does not work
  ranges(text: string): Array<[number, number]>; // the matches, never empty ones
}

const MAX_RANGES = 50;

// The search of the logs: plain text (any case), or a regular expression. A bad expression matches
// nothing and says why. Empty matches (`a*`) are skipped, so a search cannot loop forever.
export function compileSearch(text: string, regex: boolean): Search {
  if (text === "") {
    return { ok: true, problem: "", ranges: () => [] };
  }
  if (!regex) {
    const needle = text.toLowerCase();
    return {
      ok: true,
      problem: "",
      ranges: (value) => {
        const found: Array<[number, number]> = [];
        const hay = value.toLowerCase();
        let at = hay.indexOf(needle);
        while (at >= 0 && found.length < MAX_RANGES) {
          found.push([at, at + needle.length]);
          at = hay.indexOf(needle, at + needle.length);
        }
        return found;
      },
    };
  }
  let pattern: RegExp;
  try {
    pattern = new RegExp(text, "gi");
  } catch (error) {
    return { ok: false, problem: (error as Error).message, ranges: () => [] };
  }
  return {
    ok: true,
    problem: "",
    ranges: (value) => {
      const found: Array<[number, number]> = [];
      pattern.lastIndex = 0;
      let match: RegExpExecArray | null;
      while ((match = pattern.exec(value)) !== null && found.length < MAX_RANGES) {
        if (match[0].length === 0) {
          pattern.lastIndex += 1; // an empty match: step on
          if (pattern.lastIndex > value.length) {
            break;
          }
          continue;
        }
        found.push([match.index, match.index + match[0].length]);
      }
      return found;
    },
  };
}

export interface LogFilter {
  levels: LogLevel[]; // shown levels
  scope: string; // a unit or a route, "" for all
  search: string;
  regex: boolean;
}

// A line with a unit or route matches its own scope. A server line has none, so it matches when its
// text names the scope (a traceback with the unit's name or the route's path).
export function inScope(line: LogLine, scope: string): boolean {
  if (scope === "") {
    return true;
  }
  if (line.unit === scope || line.route === scope) {
    return true;
  }
  return line.text.toLowerCase().includes(scope.toLowerCase());
}

export function keep(line: LogLine, filter: LogFilter, search: Search): boolean {
  if (!filter.levels.includes(line.level) || !inScope(line, filter.scope)) {
    return false;
  }
  if (filter.search === "") {
    return true;
  }
  return search.ok && search.ranges(line.text).length > 0;
}

export interface Piece {
  text: string;
  hit: boolean;
}

// The text cut at the matches, for the page to mark.
export function highlight(text: string, ranges: Array<[number, number]>): Piece[] {
  const pieces: Piece[] = [];
  let at = 0;
  for (const [start, end] of [...ranges].sort((a, b) => a[0] - b[0])) {
    if (start < at) {
      continue; // overlaps the one before
    }
    if (start > at) {
      pieces.push({ text: text.slice(at, start), hit: false });
    }
    pieces.push({ text: text.slice(start, end), hit: true });
    at = end;
  }
  if (at < text.length || pieces.length === 0) {
    pieces.push({ text: text.slice(at), hit: false });
  }
  return pieces;
}

// Plain text of lines for the clipboard: time, level, text.
export function linesAsText(lines: LogLine[]): string {
  return lines
    .map((line) => `${new Date(line.at).toISOString().slice(11, 23)} ${line.level.toUpperCase().padEnd(5)} ${line.text}`)
    .join("\n");
}
