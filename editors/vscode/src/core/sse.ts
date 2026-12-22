// Reads server-sent events (text/event-stream) as the CLI returns them. Pure logic.
// A stream that never ends is cut by the CLI timeout; only the events that came in full are read.

export interface SseEvent {
  event: string; // "message" when the stream does not name the event
  data: string;
}

export function parseSse(text: string): SseEvent[] {
  const events: SseEvent[] = [];
  let event = "";
  let data: string[] = [];
  const flush = () => {
    if (data.length > 0) {
      events.push({ event: event || "message", data: data.join("\n") });
    }
    event = "";
    data = [];
  };
  for (const raw of text.split(/\r?\n/)) {
    if (raw === "") {
      flush();
      continue;
    }
    if (raw.startsWith(":")) {
      continue; // a comment, often a keep-alive
    }
    const cut = raw.indexOf(":");
    const field = cut === -1 ? raw : raw.slice(0, cut);
    let value = cut === -1 ? "" : raw.slice(cut + 1);
    if (value.startsWith(" ")) {
      value = value.slice(1);
    }
    if (field === "event") {
      event = value;
    } else if (field === "data") {
      data.push(value);
    }
  }
  flush();
  return events;
}
