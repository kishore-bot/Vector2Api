// Messages between the extension (host) and the Vector Studio webview.
// Types only, so both sides can import this file. Tokens never cross this boundary:
// the webview gets only whether an identity has a token.

import type { CheckResult } from "../core/scenario";
import type { OperationChange } from "../core/diff";
import type { RunsIn } from "../core/native";
import type { ParamSchema } from "../core/openapi";
import type { ErrorCodeInfo, PulseRecord } from "../core/types";
import type { ProjectFacts, ServerState } from "../core/devserver";
import type { LogLine } from "../core/logs";
import type { Strip } from "../core/metrics";
import type { SetupAction, SetupCard } from "../core/setup";

// What the Studio header shows about the app server.
export interface ServerView {
  state: ServerState;
  facts: ProjectFacts;
  protocol: string; // "HTTP/3", "HTTP/3 + HTTPS/TCP"
  mismatch: string; // the app answers somewhere else than Studio sends to
  pulseNote: string; // why there are no request lines, when Pulse cannot run here
  canAddPulse: boolean;
}

// A model of the app (an OpenAPI component schema) and the operations that use it.
export interface StudioModel {
  name: string;
  operations: string[];
}

export interface StudioOperation {
  name: string;
  unit: string;
  method: string;
  path: string;
  access: string;
  streams: boolean;
  mcp: boolean;
  declared: string | null; // "page", "get", "create", "update", "delete" for a declared route
  runsIn: RunsIn;
  hasSource: boolean; // Go to code can open it
  params: {
    path: string[];
    query: Array<{ name: string; optional: boolean }>;
    body: boolean;
  };
}

// What the OpenAPI document says about one operation, ready to show.
export interface StudioSchema {
  params: ParamSchema[];
  bodyText: string; // the body shape in one line
  answerText: string; // the shape of a successful answer
  sampleRequired: string; // JSON text: the required fields only
  sampleAll: string; // JSON text: every field
}

export interface StudioIdentity {
  name: string;
  tenant: string;
  role: string;
  hasToken: boolean;
}

export interface SavedDraft {
  operation: string;
  values: Record<string, string>;
  body: string;
  identity: string | null;
}

// One step of a scenario as the editor holds it. The checks and captures are the text lines
// that core/scenario.ts parses, so the host validates exactly what the user typed.
export interface StepDraft {
  request: string;
  checks: string;
  capture: string;
}

export interface LoadSummary {
  operation: string;
  count: number;
  errors: number;
  p50Ms: number;
  p95Ms: number;
  maxMs: number;
}

// Webview -> host
export type WebviewMessage =
  | { type: "ready" }
  | { type: "send"; draft: SavedDraft; transport: string }
  | { type: "save"; name: string; draft: SavedDraft }
  | { type: "list" }
  | { type: "load"; name: string }
  | { type: "scenarioList" }
  | { type: "scenarioLoad"; name: string }
  | { type: "scenarioSave"; name: string; steps: StepDraft[] }
  | { type: "scenarioRun"; steps: StepDraft[] }
  | { type: "loadTest"; draft: SavedDraft; count: number }
  | { type: "snapshotSave" }
  | { type: "diff"; ref: string }
  | { type: "streamStart"; draft: SavedDraft }
  | { type: "streamStop" }
  | { type: "copyCurl"; draft: SavedDraft }
  | { type: "goTo"; operation: string }
  | { type: "schemas"; force: boolean }
  | { type: "nativeCheck" }
  | { type: "server"; action: "run" | "stop" | "restart" }
  | { type: "check" }
  | { type: "buildNative" }
  | { type: "setup"; action: SetupAction }
  | { type: "enablePulse" }
  | { type: "logsClear" }
  | { type: "openRecord"; ref: string }
  | { type: "copyText"; text: string };

// Host -> webview
export type HostMessage =
  | {
      type: "init";
      operations: StudioOperation[];
      identities: StudioIdentity[];
      errorCodes: ErrorCodeInfo[];
      url: string;
      projectOpen: boolean;
      loadProblem: string; // "" when the last reload worked
      native: { source: string; parts: string[] }; // what else needs Python, from the manifest
    }
  | {
      type: "response";
      operation: string;
      status: number;
      elapsedMs: number;
      headers: Array<[string, string]>;
      body: unknown;
    }
  | { type: "pulse"; operation: string; pulse: PulseRecord | null; note: string }
  | { type: "schemas"; source: string; note: string; byName: Record<string, StudioSchema>; models: StudioModel[] }
  | { type: "error"; message: string }
  | { type: "saved"; names: string[] }
  | { type: "draft"; name: string; draft: SavedDraft }
  | { type: "notice"; message: string }
  | { type: "scenarios"; names: string[] }
  | { type: "scenario"; name: string; steps: StepDraft[] }
  | {
      type: "scenarioStep";
      index: number;
      request: string;
      ok: boolean;
      status: number | null;
      elapsedMs: number | null;
      checks: CheckResult[];
      captured: Record<string, string>;
      problem: string;
    }
  | { type: "scenarioDone"; passed: boolean; stoppedAt: number | null }
  | { type: "load"; summary: LoadSummary }
  | { type: "diff"; source: string; changes: OperationChange[] }
  | { type: "snapshot"; path: string; note: string }
  | { type: "streamStarted"; operation: string }
  | { type: "streamItem"; index: number; event: string; data: string }
  | { type: "streamEnd"; reason: string; count: number }
  | { type: "server"; view: ServerView }
  | { type: "logs"; lines: LogLine[]; reset: boolean }
  | { type: "strip"; strip: Strip }
  | { type: "setup"; card: SetupCard }
  | { type: "record"; ref: string; record: PulseRecord | null; operation: string | null; candidates: string[] }
  | { type: "palette" }
  | { type: "mode"; mode: "logs" }
  | { type: "task"; what: "check" | "build"; running: boolean; message: string };
