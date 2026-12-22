// Scenarios: saved requests run in order, with checks and values taken from earlier answers.
// Pure logic, so it is unit tested. A scenario file is plain JSON in .vector/scenarios/,
// and it never holds a token: each step names a saved request, and that request holds no token either.

export const MAX_STEPS = 50;

export type Check =
  | { kind: "status"; equals: number }
  | { kind: "under"; ms: number }
  | { kind: "exists"; path: string }
  | { kind: "equals"; path: string; value: unknown };

export interface Step {
  request: string; // name of a saved request in .vector/requests/
  checks: Check[];
  capture: Record<string, string>; // variable name -> dotted path in the body
}

export interface Scenario {
  version: 1;
  steps: Step[];
}

export interface Response {
  status: number;
  elapsedMs: number;
  body: unknown;
}

export interface CheckResult {
  label: string;
  ok: boolean;
  detail: string;
}

const NAME = /^[A-Za-z_][A-Za-z0-9_]{0,62}$/;
const REQUEST_NAME = /^[A-Za-z0-9][A-Za-z0-9_-]{0,62}$/;

// ---- the line syntax of the Studio editor ----------------------------------
// checks, one per line:   status = 201      under = 50 (milliseconds)
//                         exists = items.0.id     orders.total = 12 (JSON value)
// captures, one per line: orderId = id      first = items.0.name

export function parseCheckLines(text: string): Check[] {
  const checks: Check[] = [];
  for (const raw of text.split("\n")) {
    const line = raw.trim();
    if (line === "") {
      continue;
    }
    const cut = line.indexOf("=");
    if (cut <= 0) {
      throw new Error(`"${line}" is not a check. Write it as path = value, for example status = 200`);
    }
    const key = line.slice(0, cut).trim();
    const value = line.slice(cut + 1).trim();
    if (key === "status") {
      const number = Number(value);
      if (!Number.isInteger(number) || number < 100 || number > 599) {
        throw new Error(`status must be an HTTP status such as 200, not "${value}"`);
      }
      checks.push({ kind: "status", equals: number });
    } else if (key === "under") {
      const ms = Number(value);
      if (!Number.isFinite(ms) || ms <= 0) {
        throw new Error(`under must be a number of milliseconds, not "${value}"`);
      }
      checks.push({ kind: "under", ms });
    } else if (key === "exists") {
      checks.push({ kind: "exists", path: requirePath(value) });
    } else {
      checks.push({ kind: "equals", path: requirePath(key), value: parseValue(value, line) });
    }
  }
  return checks;
}

export function parseCaptureLines(text: string): Record<string, string> {
  const capture: Record<string, string> = {};
  for (const raw of text.split("\n")) {
    const line = raw.trim();
    if (line === "") {
      continue;
    }
    const cut = line.indexOf("=");
    if (cut <= 0) {
      throw new Error(`"${line}" is not a capture. Write it as name = path, for example orderId = id`);
    }
    const name = line.slice(0, cut).trim();
    if (!NAME.test(name)) {
      throw new Error(`"${name}" is not a variable name. Use letters, digits and _`);
    }
    capture[name] = requirePath(line.slice(cut + 1).trim());
  }
  return capture;
}

export function formatCheckLines(checks: Check[]): string {
  return checks
    .map((check) => {
      switch (check.kind) {
        case "status":
          return `status = ${check.equals}`;
        case "under":
          return `under = ${check.ms}`;
        case "exists":
          return `exists = ${check.path}`;
        case "equals":
          return `${check.path} = ${JSON.stringify(check.value)}`;
      }
    })
    .join("\n");
}

export function formatCaptureLines(capture: Record<string, string>): string {
  return Object.entries(capture)
    .map(([name, path]) => `${name} = ${path}`)
    .join("\n");
}

function requirePath(text: string): string {
  if (!/^[A-Za-z0-9_.\-]+$/.test(text)) {
    throw new Error(`"${text}" is not a path. Use names and numbers joined by dots, such as items.0.id`);
  }
  return text;
}

function parseValue(text: string, line: string): unknown {
  try {
    return JSON.parse(text);
  } catch {
    throw new Error(`The value in "${line}" must be JSON, such as 12, "paid" or true`);
  }
}

// ---- the file --------------------------------------------------------------

export function parseScenario(text: string): Scenario {
  const value = JSON.parse(text) as Partial<Scenario>;
  if (value.version !== 1 || !Array.isArray(value.steps)) {
    throw new Error("This file is not a Vector Studio scenario (version 1 with steps)");
  }
  if (value.steps.length === 0 || value.steps.length > MAX_STEPS) {
    throw new Error(`A scenario has 1 to ${MAX_STEPS} steps`);
  }
  return {
    version: 1,
    steps: value.steps.map((step, index) => {
      if (typeof step !== "object" || step === null || typeof step.request !== "string" || !REQUEST_NAME.test(step.request)) {
        throw new Error(`Step ${index + 1} needs the name of a saved request`);
      }
      const checks = Array.isArray(step.checks) ? step.checks : [];
      for (const check of checks) {
        if (!isCheck(check)) {
          throw new Error(`Step ${index + 1} has a check that Vector Studio does not know`);
        }
      }
      const capture: Record<string, string> = {};
      for (const [name, path] of Object.entries(step.capture ?? {})) {
        if (!NAME.test(name) || typeof path !== "string") {
          throw new Error(`Step ${index + 1} has a capture that is not name -> path`);
        }
        capture[name] = requirePath(path);
      }
      return { request: step.request, checks, capture };
    }),
  };
}

export function serializeScenario(scenario: Scenario): string {
  return `${JSON.stringify({ version: 1, steps: scenario.steps }, null, 2)}\n`;
}

function isCheck(value: unknown): value is Check {
  if (typeof value !== "object" || value === null) {
    return false;
  }
  const check = value as Record<string, unknown>;
  switch (check.kind) {
    case "status":
      return typeof check.equals === "number";
    case "under":
      return typeof check.ms === "number" && check.ms > 0;
    case "exists":
      return typeof check.path === "string";
    case "equals":
      return typeof check.path === "string" && "value" in check;
    default:
      return false;
  }
}

// ---- running a step --------------------------------------------------------

// A captured value as text: strings as they are, anything else as JSON.
export function displayValue(value: unknown): string {
  return typeof value === "string" ? value : JSON.stringify(value);
}

// Replaces {{name}} with a captured value in plain text. A name that was never captured is reported, not guessed.
export function fillTemplate(text: string, variables: Record<string, unknown>): { text: string; missing: string[] } {
  const missing: string[] = [];
  const filled = text.replace(/\{\{\s*([A-Za-z_][A-Za-z0-9_]*)\s*\}\}/g, (_match, name: string) => {
    if (!(name in variables)) {
      missing.push(name);
      return "";
    }
    return displayValue(variables[name]);
  });
  return { text: filled, missing: [...new Set(missing)] };
}

// Fills a JSON body. A string that is only {{name}} takes the captured value as it is, so a number
// stays a number. Other placeholders are text. Quotes in a captured value cannot break the JSON.
// A body that is not JSON is filled as text.
export function fillBody(body: string, variables: Record<string, unknown>): { text: string; missing: string[] } {
  if (body.trim() === "") {
    return { text: body, missing: [] };
  }
  let value: unknown;
  try {
    value = JSON.parse(body);
  } catch {
    return fillTemplate(body, variables);
  }
  const missing: string[] = [];
  const walk = (node: unknown): unknown => {
    if (typeof node === "string") {
      const whole = /^\{\{\s*([A-Za-z_][A-Za-z0-9_]*)\s*\}\}$/.exec(node);
      if (whole) {
        if (whole[1] in variables) {
          return variables[whole[1]];
        }
        missing.push(whole[1]);
        return node;
      }
      const filled = fillTemplate(node, variables);
      missing.push(...filled.missing);
      return filled.text;
    }
    if (Array.isArray(node)) {
      return node.map(walk);
    }
    if (typeof node === "object" && node !== null) {
      return Object.fromEntries(Object.entries(node).map(([key, item]) => [key, walk(item)]));
    }
    return node;
  };
  return { text: JSON.stringify(walk(value)), missing: [...new Set(missing)] };
}

export function readPath(value: unknown, path: string): { found: boolean; value: unknown } {
  let current: unknown = value;
  for (const part of path.split(".")) {
    if (Array.isArray(current) && /^\d+$/.test(part)) {
      current = current[Number(part)];
    } else if (typeof current === "object" && current !== null && !Array.isArray(current) && part in current) {
      current = (current as Record<string, unknown>)[part];
    } else {
      return { found: false, value: undefined };
    }
  }
  return { found: current !== undefined, value: current };
}

// The values a step keeps for later steps: the raw JSON value at each path, when it exists.
export function captureVariables(body: unknown, capture: Record<string, string>): Record<string, unknown> {
  const variables: Record<string, unknown> = {};
  for (const [name, path] of Object.entries(capture)) {
    const found = readPath(body, path);
    if (found.found) {
      variables[name] = found.value;
    }
  }
  return variables;
}

// The checks of one step. Without a status check, the step must not answer 400 or more.
export function evaluateChecks(checks: Check[], response: Response): CheckResult[] {
  const list: Check[] = checks.some((check) => check.kind === "status")
    ? checks
    : [{ kind: "status", equals: -1 }, ...checks];
  return list.map((check): CheckResult => {
    switch (check.kind) {
      case "status": {
        if (check.equals === -1) {
          const ok = response.status < 400;
          return { label: "status below 400", ok, detail: `got ${response.status}` };
        }
        return { label: `status = ${check.equals}`, ok: response.status === check.equals, detail: `got ${response.status}` };
      }
      case "under":
        return {
          label: `under ${check.ms} ms`,
          ok: response.elapsedMs < check.ms,
          detail: `took ${response.elapsedMs.toFixed(1)} ms`,
        };
      case "exists": {
        const found = readPath(response.body, check.path);
        return { label: `exists ${check.path}`, ok: found.found, detail: found.found ? "found" : "missing" };
      }
      case "equals": {
        const found = readPath(response.body, check.path);
        const ok = found.found && JSON.stringify(found.value) === JSON.stringify(check.value);
        return {
          label: `${check.path} = ${JSON.stringify(check.value)}`,
          ok,
          detail: found.found ? `got ${JSON.stringify(found.value)}` : "missing",
        };
      }
    }
  });
}
