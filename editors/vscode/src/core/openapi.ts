// Reads the app's OpenAPI document: the live /openapi.json of a running app, or the file of
// `vector export openapi`. Pure, so it is unit tested and the Studio page can use it too.
// It gives each operation its parameter types, the shape of its JSON body and a body to start from.

export type Schema = { [key: string]: unknown };

export interface ParamSchema {
  name: string;
  in: "path" | "query" | "header";
  required: boolean;
  type: string; // short text, for example "integer ≥ 1"
}

export interface OperationSchema {
  params: ParamSchema[];
  body: Schema | null; // the JSON body schema, or null when the operation takes no body
  bodyText: string; // the body shape in one short line, "" when there is none
  answerText: string; // the shape of a successful answer, "" when it is not known
}

const MAX_DEPTH = 6;
const METHODS = ["get", "put", "post", "delete", "options", "head", "patch", "trace", "query"];

function isObject(value: unknown): value is Schema {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

// One key per route. Path placeholders lose their names, because the export may rename one
// placeholder to keep the paths of one route the same.
export function routeKey(method: string, path: string): string {
  return `${method.toUpperCase()} ${path.replace(/\{[^}]*\}/g, "{}")}`;
}

// `#/components/schemas/Name` inside the same document. Anything else is left as it is.
export function resolve(schema: unknown, doc: unknown, depth = 0): Schema {
  let current: unknown = schema;
  for (let hops = 0; hops < 10 && isObject(current) && typeof current.$ref === "string"; hops++) {
    const ref = current.$ref as string;
    if (!ref.startsWith("#/") || depth > MAX_DEPTH) {
      return {};
    }
    let target: unknown = doc;
    for (const part of ref.slice(2).split("/")) {
      const key = part.replace(/~1/g, "/").replace(/~0/g, "~");
      target = isObject(target) ? target[key] : undefined;
    }
    current = target;
  }
  return isObject(current) ? current : {};
}

// The schema without its `null` choice: `anyOf: [X, {type: null}]` and `type: [X, "null"]` give X.
function nonNull(schema: Schema, doc: unknown): { schema: Schema; nullable: boolean } {
  const choices = Array.isArray(schema.anyOf) ? schema.anyOf : Array.isArray(schema.oneOf) ? schema.oneOf : null;
  if (choices) {
    const rest = choices.map((item) => resolve(item, doc)).filter((item) => item.type !== "null");
    if (rest.length === 1) {
      return { schema: rest[0], nullable: rest.length < choices.length };
    }
  }
  if (Array.isArray(schema.type)) {
    const types = (schema.type as unknown[]).filter((item) => item !== "null");
    if (types.length === 1) {
      return { schema: { ...schema, type: types[0] }, nullable: types.length < schema.type.length };
    }
  }
  return { schema, nullable: false };
}

// A bound that only says "64-bit integer", or a lower bound of 0 on a size, tells nothing: left out.
function bound(value: unknown, skipZero: boolean): number | undefined {
  if (typeof value !== "number" || Math.abs(value) >= 2 ** 53 || (skipZero && value === 0)) {
    return undefined;
  }
  return value;
}

function bounds(schema: Schema, low: string, high: string, size = false): string {
  const min = bound(schema[low], size);
  const max = bound(schema[high], false);
  if (min !== undefined && max !== undefined) {
    return ` ${min}..${max}`;
  }
  if (min !== undefined) {
    return ` ≥ ${min}`;
  }
  return max !== undefined ? ` ≤ ${max}` : "";
}

// A short, readable type: `{ number: string ≤ 20, qty?: integer 0..100, state?: "open" | "done" }`.
export function describe(raw: unknown, doc: unknown, depth = 0): string {
  const resolved = resolve(raw, doc, depth);
  const { schema, nullable } = nonNull(resolved, doc);
  const suffix = nullable ? " | null" : "";
  if (depth > MAX_DEPTH) {
    return "…";
  }
  if (Array.isArray(schema.enum)) {
    return (schema.enum as unknown[]).map((item) => JSON.stringify(item)).join(" | ") + suffix;
  }
  if ("const" in schema) {
    return JSON.stringify(schema.const) + suffix;
  }
  const choices = Array.isArray(schema.anyOf) ? schema.anyOf : Array.isArray(schema.oneOf) ? schema.oneOf : null;
  if (choices) {
    return choices.map((item) => describe(item, doc, depth + 1)).join(" | ");
  }
  switch (schema.type) {
    case "object": {
      const properties = isObject(schema.properties) ? schema.properties : {};
      const required = new Set(Array.isArray(schema.required) ? (schema.required as string[]) : []);
      const names = Object.keys(properties);
      if (names.length === 0) {
        return `object${suffix}`;
      }
      const fields = names.map((name) => `${name}${required.has(name) ? "" : "?"}: ${describe(properties[name], doc, depth + 1)}`);
      return `{ ${fields.join(", ")} }${suffix}`;
    }
    case "array":
      return `${describe(schema.items ?? {}, doc, depth + 1)}[]${suffix}`;
    case "string": {
      const format = typeof schema.format === "string" && schema.format !== "password" ? ` (${schema.format})` : "";
      const size = bounds(schema, "x-vector-min-bytes", "x-vector-max-bytes", true) || bounds(schema, "minLength", "maxLength", true);
      return `string${format}${size}${suffix}`;
    }
    case "integer":
    case "number":
      return `${schema.type}${bounds(schema, "minimum", "maximum")}${suffix}`;
    case "boolean":
    case "null":
      return `${schema.type}${schema.type === "null" ? "" : suffix}`;
    default:
      return `any${suffix}`;
  }
}

// A JSON value that fits the schema, to start a body from. `all` also fills the optional fields.
// Defaults and examples win; otherwise the smallest value that passes the bounds.
export function sampleOf(raw: unknown, doc: unknown, all: boolean, depth = 0): unknown {
  const resolved = resolve(raw, doc, depth);
  if ("default" in resolved) {
    return resolved.default;
  }
  if (Array.isArray(resolved.examples) && resolved.examples.length > 0) {
    return resolved.examples[0];
  }
  const { schema } = nonNull(resolved, doc);
  if (depth > MAX_DEPTH) {
    return null;
  }
  if (Array.isArray(schema.enum) && schema.enum.length > 0) {
    return schema.enum[0];
  }
  if ("const" in schema) {
    return schema.const;
  }
  const choices = Array.isArray(schema.anyOf) ? schema.anyOf : Array.isArray(schema.oneOf) ? schema.oneOf : null;
  if (choices && choices.length > 0) {
    return sampleOf(choices[0], doc, all, depth + 1);
  }
  switch (schema.type) {
    case "object": {
      const properties = isObject(schema.properties) ? schema.properties : {};
      const required = new Set(Array.isArray(schema.required) ? (schema.required as string[]) : []);
      const out: Record<string, unknown> = {};
      for (const [name, property] of Object.entries(properties)) {
        if (all || required.has(name)) {
          out[name] = sampleOf(property, doc, all, depth + 1);
        }
      }
      return out;
    }
    case "array":
      return [];
    case "string":
      switch (schema.format) {
        case "date-time":
          return "2026-01-01T00:00:00Z";
        case "date":
          return "2026-01-01";
        case "uuid":
          return "00000000-0000-0000-0000-000000000000";
        default: {
          if (typeof schema.pattern === "string" && schema.pattern.includes("[0-9]")) {
            return "0";
          }
          const least = Number(schema["x-vector-min-bytes"] ?? schema.minLength ?? 0);
          return Number.isInteger(least) && least > 0 && least <= 64 ? "x".repeat(least) : "";
        }
      }
    case "integer":
    case "number": {
      // 0 when the bounds allow it; otherwise the nearest end.
      const min = typeof schema.minimum === "number" ? schema.minimum : -Infinity;
      const max = typeof schema.maximum === "number" ? schema.maximum : Infinity;
      return 0 < min ? min : 0 > max ? max : 0;
    }
    case "boolean":
      return false;
    default:
      return null;
  }
}

function paramsOf(item: Schema, doc: unknown): ParamSchema[] {
  const list = Array.isArray(item.parameters) ? item.parameters : [];
  const out: ParamSchema[] = [];
  for (const raw of list) {
    const param = resolve(raw, doc);
    if (typeof param.name !== "string" || (param.in !== "path" && param.in !== "query" && param.in !== "header")) {
      continue;
    }
    out.push({ name: param.name, in: param.in, required: param.required === true, type: describe(param.schema ?? {}, doc) });
  }
  return out;
}

function jsonSchema(content: unknown): unknown {
  if (!isObject(content)) {
    return undefined;
  }
  const json = content["application/json"];
  return isObject(json) ? json.schema : undefined;
}

// Every operation of the document by `routeKey`. A document that is not OpenAPI gives an empty map.
export function operationSchemas(doc: unknown): Map<string, OperationSchema> {
  const out = new Map<string, OperationSchema>();
  if (!isObject(doc) || !isObject(doc.paths)) {
    return out;
  }
  for (const [path, rawItem] of Object.entries(doc.paths)) {
    const item = resolve(rawItem, doc);
    for (const method of METHODS) {
      const spec = item[method];
      if (!isObject(spec)) {
        continue;
      }
      const request = resolve(spec.requestBody, doc);
      const body = jsonSchema(request.content);
      const responses = isObject(spec.responses) ? spec.responses : {};
      const ok = resolve(responses["200"] ?? responses["201"], doc);
      const answer = jsonSchema(ok.content);
      out.set(routeKey(method, path), {
        params: [...paramsOf(item, doc), ...paramsOf(spec, doc)],
        body: body === undefined ? null : resolve(body, doc),
        bodyText: body === undefined ? "" : describe(body, doc),
        answerText: answer === undefined ? "" : describe(answer, doc),
      });
    }
  }
  return out;
}

// How many of the app's routes the document has. A live document from another app on the
// same port matches few of them, and is not used.
export function coverage(schemas: Map<string, OperationSchema>, routes: Array<{ method: string; path: string }>): number {
  if (routes.length === 0) {
    return 1;
  }
  const found = routes.filter((route) => schemas.has(routeKey(route.method, route.path))).length;
  return found / routes.length;
}

// The body to start a request with, as JSON text. An update starts with the required fields only,
// so a Send does not overwrite data by accident. `all` fills every field.
export function sampleBody(schema: Schema | null, doc: unknown, all: boolean): string {
  if (schema === null) {
    return "";
  }
  return JSON.stringify(sampleOf(schema, doc, all), null, 2);
}

const REF = /"#\/components\/schemas\/([^"]+)"/g;

function refsIn(value: unknown): Set<string> {
  return new Set([...JSON.stringify(value ?? null).matchAll(REF)].map((match) => decodeURIComponent(match[1])));
}

// The models of the document (its component schemas), each with the routes (`routeKey`) that use it,
// also through another model (an Order that holds Items uses Item too). For Studio's search.
export function modelsOf(doc: unknown): Array<{ name: string; routes: string[] }> {
  if (!isObject(doc) || !isObject(doc.components) || !isObject(doc.components.schemas)) {
    return [];
  }
  const schemas = doc.components.schemas as Record<string, unknown>;
  const inner = new Map(Object.entries(schemas).map(([name, schema]) => [name, refsIn(schema)]));
  const closure = (start: Set<string>): Set<string> => {
    const seen = new Set<string>();
    const todo = [...start];
    while (todo.length > 0) {
      const name = todo.pop() as string;
      if (seen.has(name)) {
        continue;
      }
      seen.add(name);
      todo.push(...(inner.get(name) ?? []));
    }
    return seen;
  };
  const users = new Map<string, string[]>(Object.keys(schemas).map((name) => [name, []]));
  if (isObject(doc.paths)) {
    for (const [path, rawItem] of Object.entries(doc.paths)) {
      const item = resolve(rawItem, doc);
      for (const method of METHODS) {
        if (!isObject(item[method])) {
          continue;
        }
        for (const name of closure(refsIn(item[method]))) {
          users.get(name)?.push(routeKey(method, path));
        }
      }
    }
  }
  return [...users].map(([name, routes]) => ({ name, routes })).sort((a, b) => a.name.localeCompare(b.name));
}
