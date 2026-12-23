// Which routes the engine answers in Rust, without Python, and why the others need Python.
// From `vector explain --json` (native_page, native_row) and, when it is there, the manifest that
// `vector build --native` writes (.vector/native/app.manifest). Pure, so it is unit tested.

import { OperationInfo } from "./types";

export interface ManifestRoute {
  name: string;
  method: string;
  path: string;
  native: boolean;
  reason: string | null;
}

export interface NativeManifest {
  version: number;
  routes: ManifestRoute[];
  missing: Array<{ part: string; reason: string }>; // parts of the app that run Python, such as jobs
  warnings: string[];
}

export interface RunsIn {
  rust: boolean; // true: answered in Rust, no Python
  known: boolean; // false: an older CLI that does not say
  label: string; // "Rust: get", "Python"
  reason: string; // one line for a tooltip
}

const HEADER = /^vector2-native (\d+) sha256:[0-9a-f]{64}$/;
const ROW_KINDS: Record<string, string> = {
  get: "query(...).get(): the row by its key",
  create: "query(...).create(...): inserts one row",
  update: "query(...).update(...): changes one row",
  delete: "query(...).delete(): deletes one row",
};

function text(value: unknown): string {
  return typeof value === "string" ? value : "";
}

// The manifest is one header line, `vector2-native <version> sha256:<hex>`, then JSON.
export function parseManifest(content: string): NativeManifest {
  const cut = content.indexOf("\n");
  const header = (cut < 0 ? content : content.slice(0, cut)).trim();
  const match = HEADER.exec(header);
  if (!match) {
    throw new Error("This is not a vector build --native manifest.");
  }
  let value: unknown;
  try {
    value = JSON.parse(content.slice(cut + 1));
  } catch {
    throw new Error("The manifest is not valid JSON. Run vector build --native again.");
  }
  const data = (typeof value === "object" && value !== null ? value : {}) as Record<string, unknown>;
  const routes = Array.isArray(data.routes) ? data.routes : [];
  const missing = Array.isArray(data.missing) ? data.missing : [];
  return {
    version: Number(match[1]),
    routes: routes.map((raw) => {
      const route = (raw ?? {}) as Record<string, unknown>;
      return {
        name: text(route.name),
        method: text(route.method),
        path: text(route.path),
        native: (route.page !== null && route.page !== undefined) || (route.row !== null && route.row !== undefined),
        reason: typeof route.reason === "string" ? route.reason : null,
      };
    }),
    missing: missing.map((raw) => {
      const part = (raw ?? {}) as Record<string, unknown>;
      return { part: text(part.part), reason: text(part.reason) };
    }),
    warnings: Array.isArray(data.warnings) ? data.warnings.map(text) : [],
  };
}

export function runsIn(operation: OperationInfo, manifest?: NativeManifest): RunsIn {
  if (operation.native_row) {
    return {
      rust: true,
      known: true,
      label: `Rust · ${operation.native_row}`,
      reason: `Declared route, no Python: ${ROW_KINDS[operation.native_row] ?? operation.native_row}.`,
    };
  }
  if (operation.native_page) {
    return { rust: true, known: true, label: "Rust · page", reason: "Declared route, no Python: query(...).page(n), one page of rows." };
  }
  const listed = manifest?.routes.find(
    (route) => route.name === operation.name && route.method === operation.method && route.path === operation.path,
  );
  if (listed?.native) {
    // The manifest is older than the code, or the CLI is: trust the newer explain, but say so.
    return { rust: true, known: true, label: "Rust", reason: "The manifest of vector build --native lists it as native." };
  }
  const known = operation.native_page !== undefined || listed !== undefined;
  const reason = listed?.reason ?? (operation.streams ? "a stream runs a Python handler" : "it runs a Python handler");
  return {
    rust: false,
    known,
    label: "Python",
    reason: known ? `Needs Python: ${reason}.` : "Update the vector CLI to see which routes run in Rust.",
  };
}

// Counts for the explorer's header: "5 of 9 routes run in Rust".
export function nativeCount(operations: OperationInfo[]): { rust: number; total: number } {
  return { rust: operations.filter((item) => runsIn(item).rust).length, total: operations.length };
}
