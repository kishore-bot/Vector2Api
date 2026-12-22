// Messages between the extension (host) and the Vector Studio webview.
// Types only, so both sides can import this file. Tokens never cross this boundary:
// the webview gets only whether an identity has a token.

import type { CheckResult } from "../core/scenario";
import type { OperationChange } from "../core/diff";
import type { ErrorCodeInfo, PulseRecord } from "../core/types";

export interface StudioOperation {
  name: string;
  unit: string;
  method: string;
  path: string;
  access: string;
  streams: boolean;
  mcp: boolean;
  params: {
    path: string[];
    query: Array<{ name: string; optional: boolean }>;
    body: boolean;
  };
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
  | { type: "streamStop" };

// Host -> webview
export type HostMessage =
  | {
      type: "init";
      operations: StudioOperation[];
      identities: StudioIdentity[];
      errorCodes: ErrorCodeInfo[];
      url: string;
      projectOpen: boolean;
    }
  | {
      type: "response";
      operation: string;
      status: number;
      elapsedMs: number;
      body: unknown;
      pulse: PulseRecord | null;
      pulseNote: string;
    }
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
  | { type: "snapshot"; path: string }
  | { type: "streamStarted"; operation: string }
  | { type: "streamItem"; index: number; event: string; data: string }
  | { type: "streamEnd"; reason: string; count: number };
