// Shapes of the JSON that the `vector` CLI prints. Every object has version 1.
// Keep in step with python/vector2/api/explain.py (app_info, operation_info)
// and python/vector2/cli/main.py (_check, _call).

export const SUPPORTED_VERSION = 1;

export interface SourceLocation {
  file: string;
  line: number;
}

export interface ParamInfo {
  name: string;
  optional: boolean;
}

export interface OperationInfo {
  name: string; // "Orders.place"
  unit: string; // "Orders"
  method: string; // "POST"
  path: string; // "/orders/{id}"
  access: string; // "public" | "known caller" | "permission orders:create"
  streams: boolean;
  essential: boolean;
  idempotent: boolean;
  transaction: string | null;
  middleware: string[];
  cache: { ttl_seconds: number; tags: string[] } | null;
  rules: Record<string, { value: unknown; from: string }>;
  injected: Record<string, { provides: string; from: string }>;
  mcp: boolean;
  source: SourceLocation | null; // the method, as "path:line" in the CLI
  params: {
    path: string[];
    query: ParamInfo[];
    body: boolean;
  };
}

export interface UnitInfo {
  name: string;
  source: SourceLocation | null;
}

export interface AppInfo {
  version: number;
  units: UnitInfo[];
  operations: OperationInfo[];
}

export interface CheckFinding {
  file: string | null;
  line: number | null;
  message: string;
  level: "error";
}

export interface CheckReport {
  version: number;
  ok: boolean;
  findings: CheckFinding[];
}

export interface CallResult {
  version: number;
  operation: string;
  status: number;
  elapsed_ms: number;
  body: unknown;
}

// A saved request in .vector/requests/<name>.json. Never holds a token.
export interface SavedRequest {
  version: number;
  operation: string;
  values: Record<string, string>;
  body: string;
  identity: string | null;
  transport: "http3";
}
