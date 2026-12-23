// The state of the app server that the extension runs, read from what `vector dev` and `vector run`
// print. Pure, so it is unit tested. Keep in step with python/vector2/cli/dev.py (`ready  URL in S s`,
// `change NAME`, `Nothing is running...`, `stopped`) and python/vector2/api/app.py (`listening on URL`).

export type ServerPhase = "stopped" | "starting" | "running" | "reloading" | "failed";

export interface ServerState {
  phase: ServerPhase;
  url: string; // where the app answers, from its own output; "" until it says
  command: string; // "vector dev app.py", to show
  flavor: string;
  detail: string; // one line about the last change of phase
  pid: number | null;
  since: number; // when the phase began, ms since 1970
  owned: boolean; // the extension started it, so it can stop it
}

export function stoppedState(detail = ""): ServerState {
  return { phase: "stopped", url: "", command: "", flavor: "", detail, pid: null, since: Date.now(), owned: false };
}

const READY = /^ready\s+(https?:\/\/\S+)(?:\s+in\s+([\d.]+)\s*s)?/;
const LISTENING = /^listening on (https?:\/\/\S+)/;
const CHANGE = /^change\s+(.+)$/;

// The state after one line of the server's output. Lines that say nothing about the state keep it.
export function readLine(state: ServerState, line: string, now = Date.now()): ServerState {
  const text = line.trim();
  const ready = READY.exec(text) ?? LISTENING.exec(text);
  if (ready) {
    const took = ready[2] ? ` in ${ready[2]} s` : "";
    return { ...state, phase: "running", url: ready[1], detail: `Ready${took}`, since: now };
  }
  const change = CHANGE.exec(text);
  if (change && state.phase !== "stopped") {
    return { ...state, phase: "reloading", detail: `Reloading after a change of ${change[1]}`, since: now };
  }
  if (text.startsWith("Nothing is running. Waiting for a change")) {
    return { ...state, phase: "failed", detail: "The app failed to load. Fix the code: it starts again on save.", since: now };
  }
  if (text.startsWith("The version before this one is still running")) {
    return { ...state, phase: "running", detail: "The new code failed to load. The version before it still serves.", since: now };
  }
  return state;
}

// The state when the process ended.
export function exited(state: ServerState, code: number | null, signal: string | null, now = Date.now()): ServerState {
  const asked = state.detail.startsWith("Stopping");
  const how = signal ? `stopped by ${signal}` : `exited with code ${code ?? "?"}`;
  return {
    ...state,
    phase: asked || code === 0 ? "stopped" : "failed",
    pid: null,
    detail: asked || code === 0 ? "Stopped." : `The server ${how}.`,
    since: now,
    owned: false,
  };
}

// A different address from the one Studio sends to is worth a word: Send uses the setting.
export function urlMismatch(state: ServerState, setting: string): string {
  if (state.url === "") {
    return "";
  }
  const norm = (value: string) => value.replace(/\/+$/, "").replace("://127.0.0.1", "://localhost").toLowerCase();
  return norm(state.url) === norm(setting)
    ? ""
    : `The app answers on ${state.url}, but Studio sends to ${setting} (setting vector2api.studio.url).`;
}

// What Run starts. `vector dev` passes a socket to its child process, which Python cannot do on
// Windows, so there it is `vector run --flavor dev`: the same app, without the reload.
export function runArguments(platform: string, target: string): { args: string[]; flavor: string; reloads: boolean } {
  return platform === "win32"
    ? { args: ["run", target, "--flavor", "dev"], flavor: "dev", reloads: false }
    : { args: ["dev", target], flavor: "dev", reloads: true };
}

export interface ProjectFacts {
  name: string; // [app] name, "" when not set
  port: number | null;
  httpTcp: boolean; // [server] http_tcp = true: Studio can read streams and /openapi.json over TCP too
  pulse: "on" | "off"; // whether the dev flavor traces requests
  sampleEvery: number | null;
}

// A few plain values of vector.toml, for the Studio header. Not a TOML parser: it reads only
// `key = value` lines of the base sections and of [flavors.dev.*], which win, as in the framework.
export function readProjectFacts(text: string): ProjectFacts {
  const values = new Map<string, string>();
  let section = "";
  for (const raw of text.split(/\r?\n/)) {
    const line = raw.replace(/\s+#.*$/, "").trim();
    const header = /^\[([A-Za-z0-9_.-]+)\]$/.exec(line);
    if (header) {
      section = header[1];
      continue;
    }
    const pair = /^([A-Za-z0-9_]+)\s*=\s*(.+)$/.exec(line);
    if (!pair) {
      continue;
    }
    const dev = section.startsWith("flavors.dev.") ? section.slice("flavors.dev.".length) : undefined;
    if (dev !== undefined) {
      values.set(`${dev}.${pair[1]}`, pair[2]);
    } else if (!section.startsWith("flavors.") && !values.has(`${section}.${pair[1]}`)) {
      values.set(`${section}.${pair[1]}`, pair[2]); // a dev value read before it wins
    }
  }
  const read = (key: string) => (values.get(key) ?? "").replace(/^"(.*)"$/, "$1");
  const number = (key: string) => (/^\d+$/.test(read(key)) ? Number(read(key)) : null);
  return {
    name: read("app.name"),
    port: number("server.port"),
    httpTcp: read("server.http_tcp") === "true",
    pulse: read("pulse.enabled") === "true" ? "on" : "off",
    sampleEvery: number("pulse.sample_every"),
  };
}

// The block that Studio adds to vector.toml, after a confirm, to trace every request in dev.
export const PULSE_BLOCK = "\n# Added by Vector Studio: trace every request in dev, for its live logs.\n[flavors.dev.pulse]\nenabled = true\nsample_every = 1\n";

// Whether Studio may add PULSE_BLOCK: not when the file already has a pulse section of its own.
export function canAddPulse(text: string): boolean {
  return !/^\s*\[(flavors\.dev\.)?pulse\]\s*$/m.test(text);
}
