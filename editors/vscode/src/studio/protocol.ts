// Messages between the extension (host) and the Vector Studio webview.
// Types only, so both sides can import this file. Tokens never cross this boundary:
// the webview gets only whether an identity has a token.

export interface StudioOperation {
  name: string;
  unit: string;
  method: string;
  path: string;
  access: string;
  streams: boolean;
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

// Webview -> host
export type WebviewMessage =
  | { type: "ready" }
  | { type: "send"; draft: SavedDraft; transport: string }
  | { type: "save"; name: string; draft: SavedDraft }
  | { type: "list" }
  | { type: "load"; name: string };

// Host -> webview
export type HostMessage =
  | {
      type: "init";
      operations: StudioOperation[];
      identities: StudioIdentity[];
      url: string;
      projectOpen: boolean;
    }
  | { type: "response"; operation: string; status: number; elapsedMs: number; body: unknown }
  | { type: "error"; message: string }
  | { type: "saved"; names: string[] }
  | { type: "draft"; name: string; draft: SavedDraft }
  | { type: "notice"; message: string };
