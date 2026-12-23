import * as fs from "fs";
import * as https from "https";

// Reads one small JSON document from the running app over https, such as its /openapi.json.
// Node has no HTTP/3, so this needs `[server] http_tcp = true`. Bounded in time and size.

export const MAX_JSON_BYTES = 8 * 1024 * 1024;

export function fetchJson(url: string, options: { ca?: string; timeoutMs: number }): Promise<unknown> {
  return new Promise((resolve, reject) => {
    let address: URL;
    try {
      address = new URL(url);
    } catch {
      reject(new Error(`${url} is not a URL.`));
      return;
    }
    if (address.protocol !== "https:") {
      reject(new Error("The app is read over https only."));
      return;
    }
    let ca: Buffer | undefined;
    if (options.ca) {
      try {
        ca = fs.readFileSync(options.ca);
      } catch (error) {
        reject(new Error(`Cannot read the certificate ${options.ca}: ${(error as Error).message}`));
        return;
      }
    }
    let settled = false;
    const done = (action: () => void) => {
      if (!settled) {
        settled = true;
        clearTimeout(timer);
        action();
      }
    };
    const request = https.request(
      {
        protocol: "https:",
        hostname: address.hostname.replace(/^\[|\]$/g, ""),
        port: address.port === "" ? 443 : Number(address.port),
        path: `${address.pathname}${address.search}`,
        method: "GET",
        headers: { accept: "application/json" },
        ca,
      },
      (response) => {
        if (response.statusCode !== 200) {
          response.resume();
          done(() => reject(new Error(`The app answered ${response.statusCode ?? "nothing"}.`)));
          return;
        }
        const chunks: Buffer[] = [];
        let size = 0;
        response.on("data", (chunk: Buffer) => {
          size += chunk.length;
          if (size > MAX_JSON_BYTES) {
            request.destroy();
            done(() => reject(new Error("The answer is larger than 8 MB.")));
            return;
          }
          chunks.push(chunk);
        });
        response.on("end", () => {
          done(() => {
            try {
              resolve(JSON.parse(Buffer.concat(chunks).toString("utf8")));
            } catch {
              reject(new Error("The answer is not JSON."));
            }
          });
        });
        response.on("error", (error) => done(() => reject(error)));
      },
    );
    const timer = setTimeout(() => {
      request.destroy();
      done(() => reject(new Error(`No answer within ${options.timeoutMs} ms.`)));
    }, options.timeoutMs);
    request.on("error", (error) => done(() => reject(error)));
    request.end();
  });
}
