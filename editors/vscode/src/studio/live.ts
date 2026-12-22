import * as fs from "fs";
import * as https from "https";
import { EventReader, SseEvent } from "../core/sse";

// A live stream (text/event-stream) read as the items arrive. It needs the app to serve TCP
// (`[server] http_tcp = true`), because it reads with Node's https, not with the CLI's HTTP/3.
// One stream runs at a time. It stops when the server ends it, the user stops it, or a limit is hit.

export const MAX_ITEMS = 500;
export const MAX_MILLISECONDS = 60_000;

export interface LiveOptions {
  url: string; // base URL of the app, https
  target: string; // path and query, already filled in
  token?: string;
  ca?: string; // PEM of the certificate to trust
}

export class LiveStream {
  private request: ReturnType<typeof https.request> | undefined;
  private timer: NodeJS.Timeout | undefined;
  private count = 0;
  private finished = false;

  constructor(
    private readonly onItem: (item: SseEvent, index: number) => void,
    private readonly onEnd: (reason: string, count: number) => void,
  ) {}

  start(options: LiveOptions): void {
    let base: URL;
    try {
      base = new URL(options.url);
    } catch {
      throw new Error(`The app address ${options.url} is not a URL.`);
    }
    if (base.protocol !== "https:") {
      throw new Error("Live streams use https.");
    }
    const headers: Record<string, string> = { accept: "text/event-stream" };
    if (options.token) {
      headers.authorization = `Bearer ${options.token}`;
    }
    let ca: Buffer | undefined;
    if (options.ca) {
      try {
        ca = fs.readFileSync(options.ca);
      } catch (error) {
        throw new Error(`Cannot read the certificate ${options.ca}: ${(error as Error).message}`);
      }
    }
    const basePath = base.pathname.replace(/\/+$/, "");
    this.request = https.request(
      {
        protocol: "https:",
        hostname: base.hostname,
        port: base.port === "" ? 443 : Number(base.port),
        path: `${basePath}${options.target}`,
        method: "GET",
        headers,
        ca,
      },
      (response) => {
        if ((response.statusCode ?? 0) >= 400) {
          response.resume();
          this.finish(`The server answered ${response.statusCode}.`);
          return;
        }
        const reader = new EventReader();
        response.setEncoding("utf8");
        response.on("data", (chunk: string) => {
          for (const item of reader.push(chunk)) {
            this.emit(item);
          }
        });
        response.on("end", () => {
          for (const item of reader.end()) {
            this.emit(item);
          }
          this.finish("The stream ended.");
        });
        response.on("error", (error) => this.finish(error.message));
      },
    );
    this.request.on("error", (error) => this.finish(error.message));
    this.timer = setTimeout(() => this.stop(`Stopped after ${MAX_MILLISECONDS / 1000} seconds.`), MAX_MILLISECONDS);
    this.request.end();
  }

  stop(reason = "Stopped."): void {
    this.request?.destroy();
    this.finish(reason);
  }

  private emit(item: SseEvent): void {
    if (this.finished) {
      return;
    }
    this.count += 1;
    this.onItem(item, this.count);
    if (this.count >= MAX_ITEMS) {
      this.stop(`Stopped after ${MAX_ITEMS} items.`);
    }
  }

  private finish(reason: string): void {
    if (this.finished) {
      return;
    }
    this.finished = true;
    if (this.timer) {
      clearTimeout(this.timer);
    }
    this.onEnd(reason, this.count);
  }
}
