// Reads server-sent events (text/event-stream) as they arrive. Pure logic, so it is unit tested.
// Text can come in pieces: a line may be cut anywhere, so the reader keeps what it has not finished.

export interface SseEvent {
  event: string; // "message" when the stream does not name the event
  data: string;
}

export class EventReader {
  private pending = "";
  private name = "";
  private data: string[] = [];

  // Feeds a piece of the stream and returns the events it completed.
  push(chunk: string): SseEvent[] {
    const events: SseEvent[] = [];
    const lines = (this.pending + chunk).split(/\r?\n/);
    this.pending = lines.pop() ?? "";
    for (const line of lines) {
      const event = this.line(line);
      if (event) {
        events.push(event);
      }
    }
    return events;
  }

  // Call when the stream ends: an event that was not closed by a blank line is still an event.
  end(): SseEvent[] {
    const events = this.push("\n");
    const last = this.dispatch();
    if (last) {
      events.push(last);
    }
    return events;
  }

  private line(raw: string): SseEvent | undefined {
    if (raw === "") {
      return this.dispatch();
    }
    if (raw.startsWith(":")) {
      return undefined; // a comment, often a keep-alive
    }
    const cut = raw.indexOf(":");
    const field = cut === -1 ? raw : raw.slice(0, cut);
    let value = cut === -1 ? "" : raw.slice(cut + 1);
    if (value.startsWith(" ")) {
      value = value.slice(1);
    }
    if (field === "event") {
      this.name = value;
    } else if (field === "data") {
      this.data.push(value);
    }
    return undefined;
  }

  private dispatch(): SseEvent | undefined {
    if (this.data.length === 0) {
      this.name = "";
      return undefined;
    }
    const event = { event: this.name || "message", data: this.data.join("\n") };
    this.name = "";
    this.data = [];
    return event;
  }
}

export function parseSse(text: string): SseEvent[] {
  const reader = new EventReader();
  return [...reader.push(text), ...reader.end()];
}
