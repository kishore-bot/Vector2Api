import { OperationInfo } from "./types";

// API diff: two `vector explain --json` snapshots, the old one and the new one.
// Pure logic. A change is breaking when a client that works today can fail after it.

export interface ApiShape {
  name: string;
  method: string;
  path: string;
  access: string;
  streams: boolean;
  mcp: boolean;
  pathParams: string[];
  requiredQuery: string[];
  optionalQuery: string[];
  body: boolean;
}

export interface OperationChange {
  name: string;
  kind: "added" | "removed" | "changed";
  breaking: boolean;
  details: string[];
}

export function shapeOf(operation: OperationInfo): ApiShape {
  return {
    name: operation.name,
    method: operation.method,
    path: operation.path,
    access: operation.access,
    streams: operation.streams,
    mcp: operation.mcp,
    pathParams: [...operation.params.path],
    requiredQuery: operation.params.query.filter((item) => !item.optional).map((item) => item.name),
    optionalQuery: operation.params.query.filter((item) => item.optional).map((item) => item.name),
    body: operation.params.body,
  };
}

export function diffApi(before: ApiShape[], after: ApiShape[]): OperationChange[] {
  const old = new Map(before.map((item) => [item.name, item]));
  const now = new Map(after.map((item) => [item.name, item]));
  const changes: OperationChange[] = [];

  for (const [name, item] of old) {
    if (!now.has(name)) {
      changes.push({ name, kind: "removed", breaking: true, details: [`${item.method} ${item.path} is gone`] });
    }
  }
  for (const [name, item] of now) {
    const previous = old.get(name);
    if (!previous) {
      changes.push({ name, kind: "added", breaking: false, details: [`${item.method} ${item.path} is new`] });
      continue;
    }
    const details: string[] = [];
    let breaking = false;
    if (previous.method !== item.method || previous.path !== item.path) {
      details.push(`route ${previous.method} ${previous.path} -> ${item.method} ${item.path}`);
      breaking = true;
    }
    if (previous.access !== item.access) {
      details.push(`access ${previous.access} -> ${item.access}`);
      // Public before and restricted now: callers who worked without a login start to fail.
      breaking ||= previous.access === "public" && item.access !== "public";
    }
    for (const name of item.requiredQuery) {
      if (!previous.requiredQuery.includes(name) && !previous.optionalQuery.includes(name)) {
        details.push(`new required value ${name}`);
        breaking = true;
      } else if (previous.optionalQuery.includes(name)) {
        details.push(`value ${name} is now required`);
        breaking = true;
      }
    }
    for (const name of item.optionalQuery) {
      if (!previous.requiredQuery.includes(name) && !previous.optionalQuery.includes(name)) {
        details.push(`new optional value ${name}`);
      } else if (previous.requiredQuery.includes(name)) {
        details.push(`value ${name} is now optional`);
      }
    }
    for (const name of [...previous.requiredQuery, ...previous.optionalQuery]) {
      if (!item.requiredQuery.includes(name) && !item.optionalQuery.includes(name)) {
        details.push(`value ${name} was removed`);
        breaking = true;
      }
    }
    if (!previous.body && item.body) {
      details.push("now takes a body");
      breaking = true;
    }
    if (previous.body && !item.body) {
      details.push("no longer takes a body");
    }
    if (previous.streams !== item.streams) {
      details.push(item.streams ? "now streams" : "no longer streams");
      breaking ||= previous.streams;
    }
    if (previous.mcp !== item.mcp) {
      details.push(item.mcp ? "now exposed to MCP" : "no longer exposed to MCP");
    }
    if (details.length > 0) {
      changes.push({ name, kind: "changed", breaking, details });
    }
  }
  return changes.sort((a, b) => Number(b.breaking) - Number(a.breaking) || a.name.localeCompare(b.name));
}
