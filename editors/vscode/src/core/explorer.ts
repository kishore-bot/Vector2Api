// The route explorer of Vector Studio: search and grouping by unit. Pure, so it is unit tested
// and the page bundles it.

export interface Explorable {
  name: string;
  unit: string;
  method: string;
  path: string;
  access: string;
  streams: boolean;
  mcp: boolean;
  rust: boolean;
  tags?: string; // more words to match, such as the models the route uses
}

// Every word of the search must match somewhere. Words also match the tags: "rust" or "native"
// for routes that run without Python, "python", "stream", "public", "mcp", and the method.
export function matches(item: Explorable, search: string): boolean {
  const words = search.toLowerCase().split(/\s+/).filter((word) => word !== "");
  if (words.length === 0) {
    return true;
  }
  const tags = [
    item.rust ? "rust native" : "python",
    item.streams ? "stream" : "",
    item.mcp ? "mcp" : "",
    item.access,
    item.tags ?? "",
  ].join(" ");
  const haystack = `${item.name} ${item.unit} ${item.method} ${item.path} ${tags}`.toLowerCase();
  return words.every((word) => haystack.includes(word));
}

export interface Group<T> {
  unit: string;
  items: T[];
}

// Units in the order the app lists them, each with its matching routes. Empty units are left out.
export function groupByUnit<T extends Explorable>(items: T[], search: string): Array<Group<T>> {
  const groups = new Map<string, T[]>();
  for (const item of items) {
    if (!matches(item, search)) {
      continue;
    }
    const list = groups.get(item.unit) ?? [];
    list.push(item);
    groups.set(item.unit, list);
  }
  return [...groups].map(([unit, list]) => ({ unit, items: list }));
}

// The next position for arrow-key moves in a list: it stops at both ends.
export function step(index: number, by: number, length: number): number {
  if (length === 0) {
    return -1;
  }
  if (index < 0) {
    return by > 0 ? 0 : length - 1;
  }
  return Math.max(0, Math.min(length - 1, index + by));
}

// "1.2 KB", for the size of an answer.
export function formatBytes(bytes: number): string {
  if (bytes < 1024) {
    return `${bytes} B`;
  }
  if (bytes < 1024 * 1024) {
    return `${(bytes / 1024).toFixed(1)} KB`;
  }
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

// The URL a request goes to, with the values filled in, for the address line of the request panel.
// A path value that is still empty shows as {name}.
export function previewTarget(
  path: string,
  pathParams: string[],
  queryParams: string[],
  values: Record<string, string>,
): string {
  let target = path;
  for (const name of pathParams) {
    const value = values[name] ?? "";
    if (value !== "") {
      target = target.replace(`{${name}}`, encodeURIComponent(value));
    }
  }
  const query = queryParams
    .filter((name) => (values[name] ?? "") !== "")
    .map((name) => `${encodeURIComponent(name)}=${encodeURIComponent(values[name])}`);
  return query.length > 0 ? `${target}?${query.join("&")}` : target;
}
