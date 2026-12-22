import { AppInfo, CallResult, CheckReport, LoadResult, PulseRecord, SUPPORTED_VERSION, SourceLocation } from "./types";

export class ParseError extends Error {}

// Reads the JSON the CLI printed. A missing or newer version is refused, so an old
// extension never reads a format it does not know.
export function parseJson(text: string, what: string): unknown {
  try {
    return JSON.parse(text);
  } catch {
    throw new ParseError(`${what} did not print JSON. Output starts with: ${text.slice(0, 80)}`);
  }
}

function checkVersion(value: unknown, what: string): asserts value is { version: number } {
  if (typeof value !== "object" || value === null || !("version" in value)) {
    throw new ParseError(`${what} has no version. Update the vector CLI and the extension together.`);
  }
  const version = (value as { version: unknown }).version;
  if (version !== SUPPORTED_VERSION) {
    throw new ParseError(`${what} is version ${String(version)}. This extension reads version ${SUPPORTED_VERSION}.`);
  }
}

export function parseSource(text: string | null | undefined): SourceLocation | null {
  if (!text) {
    return null;
  }
  // Split at the last colon: a Windows path has a colon of its own ("C:\\app.py:12").
  const cut = text.lastIndexOf(":");
  if (cut <= 0) {
    return null;
  }
  const line = Number(text.slice(cut + 1));
  if (!Number.isInteger(line) || line < 1) {
    return null;
  }
  return { file: text.slice(0, cut), line };
}

export function parseExplain(text: string): AppInfo {
  const value = parseJson(text, "vector explain --json");
  checkVersion(value, "vector explain --json");
  const info = value as AppInfo;
  // The CLI prints "path:line" strings. Turn them into locations here.
  const raw = value as unknown as {
    units: Array<{ name: string; source: string | null }>;
    operations: Array<{ source: string | null } & Record<string, unknown>>;
  };
  info.units = raw.units.map((unit) => ({ name: unit.name, source: parseSource(unit.source) }));
  info.operations = raw.operations.map((operation) => ({
    ...(operation as unknown as AppInfo["operations"][number]),
    source: parseSource(operation.source),
  }));
  info.error_codes = Array.isArray(info.error_codes) ? info.error_codes : [];
  return info;
}

export function parseCheck(text: string): CheckReport {
  const value = parseJson(text, "vector check --json");
  checkVersion(value, "vector check --json");
  return value as CheckReport;
}

export function parseCall(text: string): CallResult {
  const value = parseJson(text, "vector call --json");
  checkVersion(value, "vector call --json");
  return value as CallResult;
}

export function parseLoad(text: string): LoadResult {
  const value = parseJson(text, "vector call --load --json");
  checkVersion(value, "vector call --load --json");
  return value as LoadResult;
}

// `vector pulse` prints a plain JSON array of records. It has no version.
export function parsePulse(text: string): PulseRecord[] {
  const value = parseJson(text, "vector pulse");
  if (!Array.isArray(value)) {
    throw new ParseError("vector pulse did not print a list of records");
  }
  return value as PulseRecord[];
}
