// The pieces of pretty JSON text, so the page can color keys, strings, numbers and literals.
// The page puts each piece in a span with textContent, so no text of the app becomes markup.

export type JsonPiece = { kind: "key" | "string" | "number" | "literal" | "plain"; text: string };

// Above this size the answer shows as plain text: coloring it would make the page slow.
export const MAX_COLORED_CHARS = 200_000;

const TOKEN = /("(?:\\.|[^"\\])*")(\s*:)?|(-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?)|\b(true|false|null)\b/g;

export function jsonPieces(text: string): JsonPiece[] {
  if (text.length > MAX_COLORED_CHARS) {
    return [{ kind: "plain", text }];
  }
  const pieces: JsonPiece[] = [];
  let at = 0;
  for (const match of text.matchAll(TOKEN)) {
    const start = match.index ?? 0;
    if (start > at) {
      pieces.push({ kind: "plain", text: text.slice(at, start) });
    }
    if (match[1] !== undefined) {
      pieces.push({ kind: match[2] !== undefined ? "key" : "string", text: match[1] });
      if (match[2] !== undefined) {
        pieces.push({ kind: "plain", text: match[2] });
      }
    } else if (match[3] !== undefined) {
      pieces.push({ kind: "number", text: match[3] });
    } else {
      pieces.push({ kind: "literal", text: match[4] ?? match[0] });
    }
    at = start + match[0].length;
  }
  if (at < text.length) {
    pieces.push({ kind: "plain", text: text.slice(at) });
  }
  return pieces;
}

const REASONS: Record<number, string> = {
  200: "OK",
  201: "Created",
  202: "Accepted",
  204: "No Content",
  301: "Moved Permanently",
  302: "Found",
  304: "Not Modified",
  400: "Bad Request",
  401: "Unauthorized",
  403: "Forbidden",
  404: "Not Found",
  405: "Method Not Allowed",
  408: "Request Timeout",
  409: "Conflict",
  412: "Precondition Failed",
  413: "Content Too Large",
  415: "Unsupported Media Type",
  422: "Unprocessable Content",
  428: "Precondition Required",
  429: "Too Many Requests",
  500: "Internal Server Error",
  501: "Not Implemented",
  502: "Bad Gateway",
  503: "Service Unavailable",
  504: "Gateway Timeout",
};

// "404 Not Found"
export function statusText(status: number): string {
  const reason = REASONS[status];
  return reason ? `${status} ${reason}` : String(status);
}

export function statusKind(status: number): "ok" | "warn" | "err" {
  return status < 300 ? "ok" : status < 400 ? "warn" : "err";
}
