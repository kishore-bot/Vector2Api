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
  // Declared routes that the engine answers in Rust, without Python. Missing from an older CLI.
  native_page?: boolean; // query(Model).page(n)
  native_row?: "get" | "create" | "update" | "delete" | null; // query(Model).get() and the writes
  source: SourceLocation | null; // the method, as "path:line" in the CLI; null for a declared route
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
  error_codes: ErrorCodeInfo[]; // the framework's codes; [] from an older CLI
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
  headers?: Array<[string, string]>; // in the order they came; missing from an older CLI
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

export interface ErrorCodeInfo {
  code: string; // "E_NOT_FOUND"
  status: number;
  meaning: string;
}

// `vector call --load COUNT --json`: the times of COUNT calls, in milliseconds.
export interface LoadResult {
  version: number;
  operation: string;
  load: { count: number; errors: number; p50_ms: number; p95_ms: number; max_ms: number };
}

// One record of `vector pulse --json`. Times are nanoseconds. Spans can nest.
export interface PulseSpan {
  id: number;
  parent: number | null;
  kind: string;
  start_ns: number;
  duration_ns: number;
}

export interface PulseEvent {
  parent: number | null;
  kind: string;
  at_ns: number;
}

export interface PulseRecord {
  session: string;
  id: number;
  sequence: number;
  route: string | null;
  status: number | null;
  outcome: string;
  duration_ns: number;
  tenant: number | null;
  spans: PulseSpan[];
  events: PulseEvent[];
}
