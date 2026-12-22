// Builds argument lists for the `vector` CLI. The extension never uses a shell:
// every value is one argv entry, and names are checked so a value can't add a flag.

const OPERATION = /^[A-Za-z_][A-Za-z0-9_]*\.[A-Za-z_][A-Za-z0-9_]*$/;
const PARAM = /^[A-Za-z_][A-Za-z0-9_]*$/;

export interface CallInput {
  operation: string;
  values: Record<string, string>; // path and query values, by name
  body?: string; // JSON text
  url: string;
  ca?: string;
  timeoutSeconds: number;
}

export function buildCallArgs(input: CallInput & { load?: number }): string[] {
  if (!OPERATION.test(input.operation)) {
    throw new Error(`"${input.operation}" is not an operation name such as Orders.place`);
  }
  const args = ["call", input.operation];
  for (const [name, value] of Object.entries(input.values)) {
    if (!PARAM.test(name)) {
      throw new Error(`"${name}" is not a parameter name`);
    }
    if (value !== "") {
      args.push(`${name}=${value}`);
    }
  }
  if (input.body !== undefined && input.body.trim() !== "") {
    // The `=` form keeps a body that starts with "-" or "@" from being read as a flag or file.
    args.push(`--data=${input.body}`);
  }
  args.push("--json", "--url", input.url, "--timeout", String(input.timeoutSeconds));
  if (input.load !== undefined) {
    // The CLI calls the operation this many times and prints the p50 and p95 instead of one answer.
    args.push("--load", String(input.load));
  }
  if (input.ca) {
    args.push("--ca", input.ca);
  }
  return args;
}

export function buildExplainArgs(target = "app.py"): string[] {
  return ["explain", target, "--json"];
}

export function buildCheckArgs(target = "app.py"): string[] {
  return ["check", target, "--json"];
}

export function isLocalUrl(url: string): boolean {
  try {
    const host = new URL(url).hostname;
    return host === "localhost" || host === "127.0.0.1" || host === "[::1]" || host === "::1";
  } catch {
    return false;
  }
}

// curl for one operation. Path placeholders stay as {name} so the user fills them in.
export function curlFor(method: string, url: string, path: string, body: boolean): string {
  const base = url.replace(/\/+$/, "");
  const parts = ["curl", "--http3", "-X", method, `'${base}${path}'`];
  if (body) {
    parts.push("-H", "'content-type: application/json'", "-d", "'{}'");
  }
  return parts.join(" ");
}

// The path and query of a streaming call, for a request the extension sends itself.
// Every path placeholder must have a value. Query values that are empty are left out.
export function streamTarget(
  path: string,
  pathParams: string[],
  queryParams: string[],
  values: Record<string, string>,
): string {
  let target = path;
  for (const name of pathParams) {
    const value = values[name] ?? "";
    if (value.trim() === "") {
      throw new Error(`${name} is needed in the path`);
    }
    target = target.replace(`{${name}}`, encodeURIComponent(value));
  }
  const query = queryParams
    .filter((name) => (values[name] ?? "") !== "")
    .map((name) => `${encodeURIComponent(name)}=${encodeURIComponent(values[name])}`);
  return query.length > 0 ? `${target}?${query.join("&")}` : target;
}
