// Vector Studio page script. Runs inside the webview, not in the extension host.
// Builds every node with textContent, never innerHTML, so text from the app cannot
// inject markup. Talks to the host only through the messages in ../studio/protocol.

// Type-only aliases. No import or export statement, so tsc emits a plain script with no
// `exports` or `require`, which the webview cannot run.
type HostMessage = import("../studio/protocol").HostMessage;
type SavedDraft = import("../studio/protocol").SavedDraft;
type StudioIdentity = import("../studio/protocol").StudioIdentity;
type StudioOperation = import("../studio/protocol").StudioOperation;
type WebviewMessage = import("../studio/protocol").WebviewMessage;

declare function acquireVsCodeApi(): {
  postMessage(message: WebviewMessage): void;
};

// Everything below stays inside one function, so no name becomes a page global.
(() => {
const vscodeApi = acquireVsCodeApi();

type Tab = "body" | "timing" | "sql" | "events" | "jobs" | "trace";
const TAB_LABELS: Record<Tab, string> = {
  body: "Body",
  timing: "Timing",
  sql: "SQL",
  events: "Events",
  jobs: "Jobs",
  trace: "Trace",
};
const HISTORY_LIMIT = 20;

interface HistoryItem {
  operation: string;
  status: number;
  elapsedMs: number;
}

interface Model {
  operations: StudioOperation[];
  identities: StudioIdentity[];
  url: string;
  projectOpen: boolean;
  selected: string | null;
  drafts: Map<string, SavedDraft>;
  filter: string;
  history: HistoryItem[];
  tab: Tab;
  response: { status: number; elapsedMs: number; body: unknown } | null;
  busy: boolean;
}

const model: Model = {
  operations: [],
  identities: [],
  url: "",
  projectOpen: false,
  selected: null,
  drafts: new Map(),
  filter: "",
  history: [],
  tab: "body",
  response: null,
  busy: false,
};

function el<T extends HTMLElement = HTMLElement>(id: string): T {
  const node = document.getElementById(id);
  if (!node) {
    throw new Error(`missing element #${id}`);
  }
  return node as T;
}

function make<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  attributes: Record<string, string> = {},
  text?: string,
): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  for (const [name, value] of Object.entries(attributes)) {
    node.setAttribute(name, value);
  }
  if (text !== undefined) {
    node.textContent = text;
  }
  return node;
}

function current(): StudioOperation | undefined {
  return model.operations.find((operation) => operation.name === model.selected);
}

function draftOf(name: string): SavedDraft {
  let draft = model.drafts.get(name);
  if (!draft) {
    draft = { operation: name, values: {}, body: "", identity: null };
    model.drafts.set(name, draft);
  }
  return draft;
}

function missingValues(operation: StudioOperation, draft: SavedDraft): string[] {
  const required = [...operation.params.path, ...operation.params.query.filter((item) => !item.optional).map((item) => item.name)];
  return required.filter((name) => (draft.values[name] ?? "").trim() === "");
}

function bodyProblem(text: string): string | undefined {
  if (text.trim() === "") {
    return undefined;
  }
  try {
    JSON.parse(text);
    return undefined;
  } catch {
    return "The body is not valid JSON.";
  }
}

// ---- operations and fields -------------------------------------------------

function renderOperations(): void {
  const list = el("operations");
  list.replaceChildren();
  const needle = model.filter.trim().toLowerCase();
  const shown = model.operations.filter((operation) =>
    needle === "" || `${operation.name} ${operation.method} ${operation.path}`.toLowerCase().includes(needle),
  );
  for (const operation of shown) {
    const button = make("button", {
      type: "button",
      class: "op",
      role: "option",
      "aria-selected": String(operation.name === model.selected),
      "data-name": operation.name,
    });
    button.append(
      make("span", { class: `method m-${operation.method.toLowerCase()}` }, operation.method),
      make("span", { class: "path" }, operation.path),
      make("span", { class: "name" }, operation.name),
    );
    if (operation.streams) {
      button.append(make("span", { class: "tag" }, "stream"));
    }
    button.addEventListener("click", () => select(operation.name));
    list.append(button);
  }
  if (shown.length === 0) {
    list.append(make("p", { class: "hint" }, model.projectOpen ? "No operation matches." : "Open a folder with vector.toml."));
  }
}

function renderHistory(): void {
  const list = el("history");
  list.replaceChildren();
  for (const item of model.history) {
    const button = make("button", { type: "button", class: "op history" });
    button.append(
      make("span", { class: `status-dot ${item.status < 400 ? "ok" : "err"}` }, String(item.status)),
      make("span", { class: "name" }, `${item.operation}  ${item.elapsedMs.toFixed(1)} ms`),
    );
    button.addEventListener("click", () => select(item.operation));
    list.append(button);
  }
}

function renderSaved(names: string[]): void {
  const list = el("saved");
  list.replaceChildren();
  for (const name of names) {
    const button = make("button", { type: "button", class: "op", "data-name": name });
    button.append(make("span", { class: "name" }, name));
    button.addEventListener("click", () => vscodeApi.postMessage({ type: "load", name }));
    list.append(button);
  }
  if (names.length === 0) {
    list.append(make("p", { class: "hint" }, "Nothing saved yet."));
  }
}

function renderIdentities(): void {
  const dropdown = el<HTMLSelectElement>("identity");
  const previous = dropdown.value;
  dropdown.replaceChildren(make("option", { value: "" }, "Nobody (no token)"));
  for (const identity of model.identities) {
    const parts = [identity.name, identity.tenant, identity.role].filter((part) => part !== "");
    const label = `${parts.join(" · ")}${identity.hasToken ? "" : " (no token)"}`;
    dropdown.append(make("option", { value: identity.name }, label));
  }
  dropdown.value = previous;
}

function renderFields(operation: StudioOperation, draft: SavedDraft): void {
  const fields = el("fields");
  fields.replaceChildren();
  const inputs: Array<[string, boolean]> = [
    ...operation.params.path.map((name): [string, boolean] => [name, true]),
    ...operation.params.query.map((item): [string, boolean] => [item.name, !item.optional]),
  ];
  for (const [name, required] of inputs) {
    const label = make("label", { class: "field" });
    const input = make("input", {
      type: "text",
      "data-name": name,
      autocomplete: "off",
      placeholder: required ? "required" : "optional",
    });
    input.value = draft.values[name] ?? "";
    input.addEventListener("input", () => {
      draft.values[name] = input.value;
      updateSend();
    });
    label.append(make("span", {}, required ? `${name} *` : name), input);
    fields.append(label);
  }
  if (inputs.length === 0) {
    fields.append(make("p", { class: "hint" }, "No values to fill in."));
  }
  const bodyLabel = document.querySelector<HTMLElement>(".body-label");
  if (bodyLabel) {
    bodyLabel.hidden = !operation.params.body;
  }
}

function select(name: string): void {
  const operation = model.operations.find((item) => item.name === name);
  if (!operation) {
    return;
  }
  model.selected = name;
  const draft = draftOf(name);
  el("title").textContent = operation.name;
  el("meta").textContent = `${operation.method} ${operation.path}  ·  ${operation.access}`;
  renderFields(operation, draft);
  el<HTMLTextAreaElement>("body").value = draft.body;
  el<HTMLSelectElement>("identity").value = draft.identity ?? "";
  renderOperations();
  updateSend();
}

// Keeps the Send button honest: it is off until the required values are filled in.
function updateSend(): void {
  const operation = current();
  const sendButton = el<HTMLButtonElement>("send");
  const hint = el("hint");
  if (!operation) {
    sendButton.disabled = true;
    hint.textContent = model.projectOpen ? "" : "Open a project with vector.toml first.";
    return;
  }
  const draft = draftOf(operation.name);
  draft.body = el<HTMLTextAreaElement>("body").value;
  const missing = missingValues(operation, draft);
  const badBody = bodyProblem(draft.body);
  sendButton.disabled = model.busy || !model.projectOpen || missing.length > 0 || badBody !== undefined;
  hint.textContent = missing.length > 0
    ? `Fill in: ${missing.join(", ")}`
    : badBody ?? (model.projectOpen ? "" : "Open a project with vector.toml first.");
}

function snapshot(): SavedDraft {
  const operation = current();
  if (!operation) {
    throw new Error("No operation selected");
  }
  const draft = draftOf(operation.name);
  draft.body = el<HTMLTextAreaElement>("body").value;
  const identity = el<HTMLSelectElement>("identity").value;
  draft.identity = identity === "" ? null : identity;
  return { operation: draft.operation, values: { ...draft.values }, body: draft.body, identity: draft.identity };
}

// ---- response --------------------------------------------------------------

function setStatus(text: string, kind: "" | "ok" | "warn" | "err"): void {
  const status = el("status");
  status.textContent = text;
  status.className = `status ${kind}`.trim();
}

function renderTab(): void {
  const panel = el("panel");
  panel.replaceChildren();
  document.querySelectorAll<HTMLButtonElement>(".tabs button").forEach((button) => {
    button.setAttribute("aria-selected", String(button.dataset.tab === model.tab));
  });
  const response = model.response;
  if (model.tab === "body") {
    if (!response) {
      panel.append(make("p", { class: "hint" }, "Send a request to see the answer here."));
      return;
    }
    panel.append(make("pre", { class: "code" }, response.body === undefined ? "" : JSON.stringify(response.body, null, 2)));
    return;
  }
  if (model.tab === "timing") {
    if (!response) {
      panel.append(make("p", { class: "hint" }, "No timing yet."));
      return;
    }
    panel.append(
      make("p", {}, `Call time: ${response.elapsedMs.toFixed(2)} ms`),
      make("p", { class: "hint" }, "Measured by the CLI around the HTTP/3 call. It does not include the CLI start-up, and it does not split database and Python time yet."),
    );
    return;
  }
  panel.append(
    make(
      "p",
      { class: "hint" },
      `${TAB_LABELS[model.tab]} is not in the answer yet. The CLI call returns the status, the time and the body. This tab fills in when the local Pulse stream exists.`,
    ),
  );
}

function showResponse(message: Extract<HostMessage, { type: "response" }>): void {
  model.response = { status: message.status, elapsedMs: message.elapsedMs, body: message.body };
  model.history.unshift({ operation: message.operation, status: message.status, elapsedMs: message.elapsedMs });
  model.history = model.history.slice(0, HISTORY_LIMIT);
  renderHistory();
  setStatus(
    `${message.status}  ·  ${message.elapsedMs.toFixed(1)} ms`,
    message.status < 300 ? "ok" : message.status < 400 ? "warn" : "err",
  );
  renderTab();
}

// ---- events ----------------------------------------------------------------

function send(): void {
  if (el<HTMLButtonElement>("send").disabled) {
    return;
  }
  model.busy = true;
  updateSend();
  setStatus("Sending…", "");
  vscodeApi.postMessage({
    type: "send",
    draft: snapshot(),
    transport: el<HTMLSelectElement>("transport").value,
  });
}

function saveDraft(): void {
  const name = el<HTMLInputElement>("saveName").value.trim();
  if (name === "") {
    el("hint").textContent = "Give the request a name first.";
    return;
  }
  vscodeApi.postMessage({ type: "save", name, draft: snapshot() });
}

window.addEventListener("message", (event: MessageEvent<HostMessage>) => {
  const message = event.data;
  switch (message.type) {
    case "init":
      model.operations = message.operations;
      model.identities = message.identities;
      model.url = message.url;
      model.projectOpen = message.projectOpen;
      renderIdentities();
      renderOperations();
      el("meta").title = model.url;
      updateSend();
      break;
    case "response":
      model.busy = false;
      showResponse(message);
      updateSend();
      break;
    case "error":
      model.busy = false;
      setStatus("Error", "err");
      el("panel").replaceChildren(make("pre", { class: "code error" }, message.message));
      updateSend();
      break;
    case "saved":
      renderSaved(message.names);
      break;
    case "draft":
      if (message.name === "" && model.drafts.has(message.draft.operation)) {
        select(message.draft.operation);
      } else {
        model.drafts.set(message.draft.operation, { ...message.draft, values: { ...message.draft.values } });
        select(message.draft.operation);
        if (message.name !== "") {
          el<HTMLInputElement>("saveName").value = message.name;
        }
      }
      break;
    case "notice":
      el("hint").textContent = message.message;
      break;
    default:
      break;
  }
});

// ---- wiring ----------------------------------------------------------------

el("send").addEventListener("click", send);
el("save").addEventListener("click", saveDraft);
el("identity").addEventListener("change", () => {
  const operation = current();
  if (operation) {
    draftOf(operation.name).identity = el<HTMLSelectElement>("identity").value || null;
  }
});
el("body").addEventListener("input", updateSend);
el("search").addEventListener("input", (event) => {
  model.filter = (event.target as HTMLInputElement).value;
  renderOperations();
});
el("search").addEventListener("keydown", (event) => {
  if (event.key === "ArrowDown") {
    event.preventDefault();
    document.querySelector<HTMLButtonElement>("#operations .op")?.focus();
  }
});
document.querySelectorAll<HTMLButtonElement>(".tabs button").forEach((button) => {
  button.addEventListener("click", () => {
    model.tab = (button.dataset.tab ?? "body") as Tab;
    renderTab();
  });
});
document.addEventListener("keydown", (event) => {
  const modifier = event.ctrlKey || event.metaKey;
  if (modifier && event.key === "Enter") {
    event.preventDefault();
    send();
  } else if (modifier && event.key.toLowerCase() === "k") {
    event.preventDefault();
    el<HTMLInputElement>("search").focus();
    el<HTMLInputElement>("search").select();
  }
});

vscodeApi.postMessage({ type: "ready" });
renderTab();
})();
