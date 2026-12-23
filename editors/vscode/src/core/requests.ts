import { SavedRequest } from "./types";

// Saved requests are plain JSON in .vector/requests/, so Git can review them.
// They never hold a token: the identity is only a name.

const NAME = /^[A-Za-z0-9][A-Za-z0-9_-]{0,62}$/;

export function requestFileName(name: string): string {
  if (!NAME.test(name)) {
    throw new Error("Use 1 to 63 letters, digits, - or _ for the request name");
  }
  return `${name}.json`;
}

export function serializeRequest(request: SavedRequest): string {
  const clean: SavedRequest = {
    version: 1,
    operation: request.operation,
    values: { ...request.values },
    body: request.body,
    identity: request.identity,
    transport: "http3",
  };
  return `${JSON.stringify(clean, null, 2)}\n`;
}

export function parseRequest(text: string): SavedRequest {
  const value = JSON.parse(text) as Partial<SavedRequest>;
  if (value.version !== 1 || typeof value.operation !== "string") {
    throw new Error("This file is not a Vector Studio request (version 1)");
  }
  const values: Record<string, string> = {};
  for (const [key, item] of Object.entries(value.values ?? {})) {
    values[key] = String(item);
  }
  return {
    version: 1,
    operation: value.operation,
    values,
    body: typeof value.body === "string" ? value.body : "",
    identity: typeof value.identity === "string" ? value.identity : null,
    transport: "http3",
  };
}

// What to tell after a save. A project made by `vector new` has `.vector/` in .gitignore, so
// "commit it" is only said when Git does not ignore the file.
export function shareNote(relative: string, ignored: boolean | null): string {
  const shown = relative.split("\\").join("/");
  if (ignored === null) {
    return `Saved ${shown}.`;
  }
  if (!ignored) {
    return `Saved ${shown}. Commit it with the code.`;
  }
  const folder = shown.split("/").slice(0, 2).join("/");
  return `Saved ${shown}. Git ignores it. To commit it, write .vector/* instead of .vector/ in .gitignore and add !${folder}/ below it.`;
}
