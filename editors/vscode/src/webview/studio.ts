// Vector Studio page script. Runs inside the webview, not in the extension host.
// Builds every node with textContent, never innerHTML, so text from the app cannot
// inject markup. Talks to the host only through the messages in ../studio/protocol.

// Bundled into one plain script by esbuild (see package.json), so the page can import the core
// modules. The type aliases below keep the message types in one place.
import { eventRows, sqlRows, timingRows, traceRows } from "../core/pulse";
import { parseSse } from "../core/sse";
type HostMessage = import("../studio/protocol").HostMessage;
type SavedDraft = import("../studio/protocol").SavedDraft;
type StepDraft = import("../studio/protocol").StepDraft;
type StudioIdentity = import("../studio/protocol").StudioIdentity;
type StudioOperation = import("../studio/protocol").StudioOperation;
type WebviewMessage = import("../studio/protocol").WebviewMessage;
type LoadSummary = import("../studio/protocol").LoadSummary;
type CheckResult = import("../core/scenario").CheckResult;
type OperationChange = import("../core/diff").OperationChange;
type ErrorCodeInfo = import("../core/types").ErrorCodeInfo;
type PulseRecord = import("../core/types").PulseRecord;

declare function acquireVsCodeApi(): {
  postMessage(message: WebviewMessage): void;
};

// Everything below stays inside one function, so no name becomes a page global.
(() => {
const vscodeApi = acquireVsCodeApi();

type Tab = "body" | "timing" | "sql" | "events" | "jobs" | "trace" | "stream";
type Mode = "request" | "scenario" | "diff" | "errors" | "mcp" | "load";
const HISTORY_LIMIT = 20;

interface HistoryItem {
  operation: string;
  status: number;
  elapsedMs: number;
}

interface StepResult {
  index: number;
  request: string;
  ok: boolean;
  status: number | null;
  elapsedMs: number | null;
  checks: CheckResult[];
  captured: Record<string, string>;
  problem: string;
}

interface Model {
  operations: StudioOperation[];
  identities: StudioIdentity[];
  errorCodes: ErrorCodeInfo[];
  url: string;
  projectOpen: boolean;
  selected: string | null;
  drafts: Map<string, SavedDraft>;
  filter: string;
  history: HistoryItem[];
  tab: Tab;
  mode: Mode;
  response: { status: number; elapsedMs: number; body: unknown; pulse: PulseRecord | null; pulseNote: string } | null;
  busy: boolean;
  savedNames: string[];
  scenarioNames: string[];
  steps: StepDraft[];
  stepResults: StepResult[];
  scenarioPassed: boolean | null;
  diff: { source: string; changes: OperationChange[] } | null;
  diffError: string;
  load: LoadSummary | null;
  errorFilter: string;
  live: { running: boolean; items: Array<{ event: string; data: string }>; note: string };
}

const model: Model = {
  operations: [],
  identities: [],
  errorCodes: [],
  url: "",
  projectOpen: false,
  selected: null,
  drafts: new Map(),
  filter: "",
  history: [],
  tab: "body",
  mode: "request",
  response: null,
  busy: false,
  savedNames: [],
  scenarioNames: [],
  steps: [],
  stepResults: [],
  scenarioPassed: null,
  diff: null,
  diffError: "",
  load: null,
  errorFilter: "",
  live: { running: false, items: [], note: "" },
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

function ms(value: number | null): string {
  return value === null ? "" : `${value.toFixed(1)} ms`;
}

// ---- mode bar --------------------------------------------------------------

function setMode(mode: Mode): void {
  model.mode = mode;
  document.querySelectorAll<HTMLButtonElement>(".modes button").forEach((button) => {
    button.setAttribute("aria-selected", String(button.dataset.mode === mode));
  });
  document.querySelectorAll<HTMLElement>(".mode").forEach((section) => {
    section.hidden = section.id !== `mode-${mode}`;
  });
  if (mode === "scenario") {
    renderSteps();
    renderScenarioPicker();
  } else if (mode === "diff") {
    renderDiff();
  } else if (mode === "errors") {
    renderErrors();
  } else if (mode === "mcp") {
    renderMcp();
  } else if (mode === "load") {
    renderLoad();
  }
}

// ---- operations, saved requests and scenarios (left pane) -------------------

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

function renderSaved(): void {
  const list = el("saved");
  list.replaceChildren();
  for (const name of model.savedNames) {
    const button = make("button", { type: "button", class: "op", "data-name": name });
    button.append(make("span", { class: "name" }, name));
    button.addEventListener("click", () => vscodeApi.postMessage({ type: "load", name }));
    list.append(button);
  }
  if (model.savedNames.length === 0) {
    list.append(make("p", { class: "hint" }, "Nothing saved yet."));
  }
}

function renderScenarioList(): void {
  const list = el("scenarios");
  list.replaceChildren();
  for (const name of model.scenarioNames) {
    const button = make("button", { type: "button", class: "op", "data-name": name });
    button.append(make("span", { class: "name" }, name));
    button.addEventListener("click", () => {
      setMode("scenario");
      vscodeApi.postMessage({ type: "scenarioLoad", name });
    });
    list.append(button);
  }
  if (model.scenarioNames.length === 0) {
    list.append(make("p", { class: "hint" }, "No scenarios yet."));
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

// ---- request builder -------------------------------------------------------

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
  el("meta").textContent = `${operation.method} ${operation.path}  ·  ${operation.access}${operation.mcp ? "  ·  MCP" : ""}`;
  renderFields(operation, draft);
  el<HTMLTextAreaElement>("body").value = draft.body;
  el<HTMLSelectElement>("identity").value = draft.identity ?? "";
  renderOperations();
  updateSend();
  if (model.mode !== "request") {
    setMode("request");
  }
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

// ---- scenarios -------------------------------------------------------------

function renderScenarioPicker(): void {
  const pick = el<HTMLSelectElement>("scenario-pick");
  pick.replaceChildren(make("option", { value: "" }, model.scenarioNames.length === 0 ? "No scenarios yet" : "Choose"));
  for (const name of model.scenarioNames) {
    pick.append(make("option", { value: name }, name));
  }
  const add = el<HTMLSelectElement>("step-pick");
  const previous = add.value;
  add.replaceChildren(make("option", { value: "" }, model.savedNames.length === 0 ? "No saved requests yet" : "Choose a request"));
  for (const name of model.savedNames) {
    add.append(make("option", { value: name }, name));
  }
  add.value = previous;
}

function renderSteps(): void {
  const list = el("steps");
  list.replaceChildren();
  model.steps.forEach((step, index) => {
    const item = make("li", { class: "step" });
    const head = make("div", { class: "step-head" });
    head.append(make("span", { class: "step-no" }, String(index + 1)), make("span", { class: "step-name" }, step.request));
    const moves = make("span", { class: "step-moves" });
    const up = make("button", { type: "button", class: "secondary small", title: "Move up" }, "↑");
    const down = make("button", { type: "button", class: "secondary small", title: "Move down" }, "↓");
    const remove = make("button", { type: "button", class: "secondary small", title: "Remove" }, "✕");
    up.disabled = index === 0;
    down.disabled = index === model.steps.length - 1;
    up.addEventListener("click", () => moveStep(index, -1));
    down.addEventListener("click", () => moveStep(index, 1));
    remove.addEventListener("click", () => {
      model.steps.splice(index, 1);
      renderSteps();
    });
    moves.append(up, down, remove);
    head.append(moves);
    item.append(head);

    const checks = make("textarea", { rows: "3", spellcheck: "false", placeholder: "status = 201\nexists = id\ntotal = 12", "aria-label": "Checks" });
    checks.value = step.checks;
    checks.addEventListener("input", () => {
      step.checks = checks.value;
    });
    const capture = make("textarea", { rows: "2", spellcheck: "false", placeholder: "orderId = id", "aria-label": "Capture" });
    capture.value = step.capture;
    capture.addEventListener("input", () => {
      step.capture = capture.value;
    });
    item.append(
      make("label", { class: "stack-label" }, "Checks (one per line)"),
      checks,
      make("label", { class: "stack-label" }, "Capture for later steps (name = path)"),
      capture,
    );
    list.append(item);
  });
  if (model.steps.length === 0) {
    list.append(make("li", { class: "hint" }, "No steps yet. Pick a saved request and add it."));
  }
}

function moveStep(index: number, by: number): void {
  const target = index + by;
  if (target < 0 || target >= model.steps.length) {
    return;
  }
  const [moved] = model.steps.splice(index, 1);
  model.steps.splice(target, 0, moved);
  renderSteps();
}

function renderScenarioResults(): void {
  const panel = el("scenario-results");
  panel.replaceChildren();
  if (model.stepResults.length === 0 && model.scenarioPassed === null) {
    return;
  }
  for (const result of model.stepResults) {
    const card = make("div", { class: `card ${result.ok ? "pass" : "fail"}` });
    card.append(
      make("div", { class: "card-head" }, `${result.index + 1}. ${result.request}  ${result.status ?? ""}  ${ms(result.elapsedMs)}`),
    );
    for (const check of result.checks) {
      card.append(make("div", { class: check.ok ? "check ok" : "check bad" }, `${check.ok ? "✓" : "✗"} ${check.label}  (${check.detail})`));
    }
    const captured = Object.entries(result.captured);
    if (captured.length > 0) {
      card.append(make("div", { class: "hint" }, `Captured: ${captured.map(([name, value]) => `${name} = ${value}`).join(", ")}`));
    }
    if (result.problem !== "") {
      card.append(make("pre", { class: "code error" }, result.problem));
    }
    panel.append(card);
  }
  if (model.scenarioPassed !== null) {
    panel.append(
      make(
        "p",
        { class: model.scenarioPassed ? "status ok" : "status err" },
        model.scenarioPassed ? "All steps passed." : "The scenario stopped. Steps after the failing one did not run.",
      ),
    );
  }
}

// ---- API diff --------------------------------------------------------------

function renderDiff(): void {
  const panel = el("diff-results");
  panel.replaceChildren();
  if (model.diffError !== "") {
    panel.append(make("pre", { class: "code error" }, model.diffError));
  }
  const diff = model.diff;
  if (!diff) {
    return;
  }
  const breaking = diff.changes.filter((change) => change.breaking).length;
  panel.append(
    make("p", { class: "meta" }, `Compared with ${diff.source}. ${diff.changes.length} change(s), ${breaking} breaking.`),
  );
  if (diff.changes.length === 0) {
    panel.append(make("p", { class: "status ok" }, "No change in the API."));
    return;
  }
  for (const change of diff.changes) {
    const card = make("div", { class: `card ${change.breaking ? "fail" : ""}`.trim() });
    const badges = make("div", { class: "card-head" });
    badges.append(
      make("span", { class: "tag" }, change.kind),
      make("span", { class: change.breaking ? "tag breaking" : "tag" }, change.breaking ? "breaking" : "compatible"),
      make("span", { class: "name" }, `  ${change.name}`),
    );
    card.append(badges);
    for (const detail of change.details) {
      card.append(make("div", { class: "hint" }, `· ${detail}`));
    }
    panel.append(card);
  }
}

// ---- errors and MCP ---------------------------------------------------------

function renderErrors(): void {
  const list = el("error-list");
  list.replaceChildren();
  const needle = model.errorFilter.trim().toLowerCase();
  const shown = model.errorCodes.filter((item) => needle === "" || `${item.code} ${item.status} ${item.meaning}`.toLowerCase().includes(needle));
  for (const item of shown) {
    const row = make("div", { class: "row-item" });
    row.append(
      make("span", { class: "code-name" }, item.code),
      make("span", { class: `status-dot ${item.status < 500 ? "warn" : "err"}` }, String(item.status)),
      make("span", { class: "hint" }, item.meaning),
    );
    list.append(row);
  }
  if (shown.length === 0) {
    list.append(make("p", { class: "hint" }, model.errorCodes.length === 0 ? "Open a project to see its error codes." : "No code matches."));
  }
}

function renderMcp(): void {
  const list = el("mcp-list");
  list.replaceChildren();
  const exposed = model.operations.filter((operation) => operation.mcp).length;
  el("mcp-summary").textContent = `${exposed} of ${model.operations.length} operations exposed to agents`;
  for (const operation of model.operations) {
    const row = make("div", { class: "row-item" });
    row.append(
      make("span", { class: `method m-${operation.method.toLowerCase()}` }, operation.method),
      make("span", { class: "path" }, operation.path),
      make("span", { class: "name" }, operation.name),
      make(
        "span",
        { class: operation.mcp ? "tag ok" : "tag" },
        operation.mcp ? "exposed" : "not exposed (mcp=False)",
      ),
    );
    list.append(row);
  }
  if (model.operations.length === 0) {
    list.append(make("p", { class: "hint" }, "Open a project to see its operations."));
  }
}

// ---- load test -------------------------------------------------------------

function renderLoad(): void {
  const panel = el("load-results");
  panel.replaceChildren();
  const summary = model.load;
  if (!summary) {
    panel.append(make("p", { class: "hint" }, current() ? `Ready to call ${current()?.name ?? ""}.` : "Pick an operation in Request first."));
    return;
  }
  const grid = make("div", { class: "stats" });
  const cells: Array<[string, string]> = [
    ["calls", String(summary.count)],
    ["errors", String(summary.errors)],
    ["p50", `${summary.p50Ms.toFixed(1)} ms`],
    ["p95", `${summary.p95Ms.toFixed(1)} ms`],
    ["max", `${summary.maxMs.toFixed(1)} ms`],
  ];
  for (const [label, value] of cells) {
    const cell = make("div", { class: "stat" });
    cell.append(make("span", { class: "stat-value" }, value), make("span", { class: "hint" }, label));
    grid.append(cell);
  }
  panel.append(make("p", { class: "meta" }, `${summary.operation}`), grid);
  if (summary.errors > 0) {
    panel.append(make("p", { class: "status warn" }, `${summary.errors} call(s) answered 400 or more.`));
  }
}

// ---- response --------------------------------------------------------------

function setStatus(text: string, kind: "" | "ok" | "warn" | "err"): void {
  const status = el("status");
  status.textContent = text;
  status.className = `status ${kind}`.trim();
}

function bar(share: number): HTMLElement {
  const track = make("div", { class: "bar-track" });
  const fill = make("div", { class: "bar-fill" });
  fill.style.width = `${Math.max(0, Math.min(100, share)).toFixed(1)}%`;
  track.append(fill);
  return track;
}

function pulseNote(panel: HTMLElement): void {
  const note = model.response?.pulseNote ?? "";
  if (note !== "") {
    panel.append(make("p", { class: "hint" }, note));
  }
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
    const text = typeof response.body === "string" ? response.body : JSON.stringify(response.body, null, 2);
    panel.append(make("pre", { class: "code" }, response.body === undefined ? "" : text));
    return;
  }
  if (model.tab === "timing") {
    if (!response) {
      panel.append(make("p", { class: "hint" }, "No timing yet."));
      return;
    }
    panel.append(make("p", {}, `Call time: ${response.elapsedMs.toFixed(2)} ms (measured by the CLI around the HTTP/3 call).`));
    const pulse = response.pulse;
    if (!pulse) {
      pulseNote(panel);
      return;
    }
    panel.append(make("p", { class: "hint" }, `Server time ${ms(pulse.duration_ns / 1e6)}. Spans can nest, so the rows may add up to more than the server time.`));
    const rows = timingRows(pulse);
    const total = rows.reduce((sum, row) => sum + row.ms, 0);
    for (const row of rows) {
      const line = make("div", { class: "timing-row" });
      line.append(
        make("span", { class: "timing-kind" }, `${row.kind} ×${row.count}`),
        bar(total > 0 ? (row.ms / total) * 100 : 0),
        make("span", { class: "timing-ms" }, ms(row.ms)),
      );
      panel.append(line);
    }
    return;
  }
  if (model.tab === "sql") {
    renderSql(panel);
    return;
  }
  if (model.tab === "events") {
    renderEvents(panel);
    return;
  }
  if (model.tab === "jobs") {
    renderJobs(panel);
    return;
  }
  if (model.tab === "trace") {
    renderTrace(panel);
    return;
  }
  renderStream(panel);
}


function renderSql(panel: HTMLElement): void {
  const pulse = model.response?.pulse;
  if (!pulse) {
    panel.append(make("p", { class: "hint" }, "No Pulse record for this request."));
    pulseNote(panel);
    return;
  }
  const rows = sqlRows(pulse);
  panel.append(make("p", { class: "hint" }, "Pulse keeps no SQL text. Each row is one database call, with its time."));
  if (rows.length === 0) {
    panel.append(make("p", {}, "No database calls in this request."));
  }
  for (const row of rows) {
    if (row.slow) {
      panel.append(make("div", { class: "row-item status warn" }, `at ${row.startMs.toFixed(2)} ms  ·  slow query`));
    } else {
      panel.append(make("div", { class: "row-item" }, `at ${row.startMs.toFixed(2)} ms  ·  ${row.ms.toFixed(2)} ms`));
    }
  }
}

function renderEvents(panel: HTMLElement): void {
  const pulse = model.response?.pulse;
  if (!pulse) {
    panel.append(make("p", { class: "hint" }, "No Pulse record for this request."));
    pulseNote(panel);
    return;
  }
  const rows = eventRows(pulse);
  if (rows.length === 0) {
    panel.append(make("p", {}, "No events in this request."));
  }
  for (const row of rows) {
    const where = row.where === "" ? "" : `  ·  ${row.where}`;
    panel.append(make("div", { class: "row-item" }, `at ${row.atMs.toFixed(2)} ms  ·  ${row.kind}${where}`));
  }
}

function renderJobs(panel: HTMLElement): void {
  const pulse = model.response?.pulse;
  if (!pulse) {
    panel.append(make("p", { class: "hint" }, "No Pulse record for this request."));
    pulseNote(panel);
    return;
  }
  const jobs = pulse.spans.filter((span) => span.kind === "job").sort((a, b) => a.start_ns - b.start_ns);
  if (jobs.length === 0) {
    panel.append(make("p", {}, "No background jobs ran in this request."));
  }
  for (const job of jobs) {
    panel.append(make("div", { class: "row-item" }, `job  at ${(job.start_ns / 1e6).toFixed(2)} ms  ·  ${(job.duration_ns / 1e6).toFixed(2)} ms`));
  }
}

function renderTrace(panel: HTMLElement): void {
  const pulse = model.response?.pulse;
  if (!pulse) {
    panel.append(make("p", { class: "hint" }, "No Pulse record for this request."));
    pulseNote(panel);
    return;
  }
  panel.append(make("p", { class: "hint" }, `Route ${pulse.route ?? ""}  ·  ${pulse.outcome}  ·  ${(pulse.duration_ns / 1e6).toFixed(2)} ms`));
  const rows = traceRows(pulse);
  if (rows.length === 0) {
    panel.append(make("p", {}, "No spans in this record."));
  }
  for (const row of rows) {
    const line = make("div", { class: "trace-row" });
    line.style.setProperty("--depth", String(row.depth));
    line.append(make("span", { class: "trace-kind" }, row.kind), make("span", { class: "timing-ms" }, `${row.ms.toFixed(2)} ms`));
    panel.append(line);
  }
}

function renderStream(panel: HTMLElement): void {
  const operation = current();
  const toolbar = make("div", { class: "actions" });
  const start = make("button", { type: "button" }, "Start live stream");
  start.disabled = !operation?.streams || model.live.running || model.busy;
  start.addEventListener("click", () => {
    if (current()) {
      model.live = { running: true, items: [], note: "Opening…" };
      vscodeApi.postMessage({ type: "streamStart", draft: snapshot() });
      renderTab();
    }
  });
  const stop = make("button", { type: "button", class: "secondary" }, "Stop");
  stop.disabled = !model.live.running;
  stop.addEventListener("click", () => vscodeApi.postMessage({ type: "streamStop" }));
  toolbar.append(start, stop);
  panel.append(
    make(
      "p",
      { class: "hint" },
      "Live items of a streaming operation, as they arrive. Needs [server] http_tcp = true in vector.toml, and it reads over https. Stops at the server's end, on Stop, after 500 items or after 60 seconds.",
    ),
    toolbar,
  );
  if (model.live.note !== "") {
    panel.append(make("p", { class: "status" }, model.live.note));
  }
  for (const item of model.live.items) {
    const card = make("div", { class: "card" });
    card.append(make("div", { class: "card-head" }, item.event), make("pre", { class: "code" }, item.data));
    panel.append(card);
  }
  if (model.live.items.length > 0 || model.live.running) {
    return;
  }
  const response = model.response;
  if (!response) {
    panel.append(make("p", {}, "Send a stream operation, or start it live, to see its items here."));
    return;
  }
  if (typeof response.body !== "string") {
    panel.append(make("p", {}, "This answer is not a stream."));
    return;
  }
  const sse = parseSse(response.body);
  const items = sse.length > 0
    ? sse
    : response.body.split("\n").filter((line) => line.trim() !== "").map((line, index) => ({ event: `item ${index + 1}`, data: line }));
  if (items.length === 0) {
    panel.append(make("p", {}, "The answer has no items."));
    return;
  }
  for (const item of items) {
    const card = make("div", { class: "card" });
    card.append(make("div", { class: "card-head" }, item.event));
    card.append(make("pre", { class: "code" }, item.data));
    panel.append(card);
  }
}

function showResponse(message: Extract<HostMessage, { type: "response" }>): void {
  model.response = {
    status: message.status,
    elapsedMs: message.elapsedMs,
    body: message.body,
    pulse: message.pulse,
    pulseNote: message.pulseNote,
  };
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

function runScenario(): void {
  if (model.steps.length === 0) {
    el("scenario-results").replaceChildren(make("p", { class: "hint" }, "Add at least one step first."));
    return;
  }
  model.stepResults = [];
  model.scenarioPassed = null;
  renderScenarioResults();
  vscodeApi.postMessage({ type: "scenarioRun", steps: model.steps.map((step) => ({ ...step })) });
}

function saveScenario(): void {
  const name = el<HTMLInputElement>("scenario-name").value.trim();
  if (name === "") {
    el("scenario-results").replaceChildren(make("p", { class: "hint" }, "Give the scenario a name first."));
    return;
  }
  vscodeApi.postMessage({ type: "scenarioSave", name, steps: model.steps.map((step) => ({ ...step })) });
}

function runLoad(): void {
  const operation = current();
  if (!operation) {
    el("load-results").replaceChildren(make("p", { class: "hint" }, "Pick an operation in Request first."));
    return;
  }
  const count = Number(el<HTMLInputElement>("load-count").value);
  model.load = null;
  el("load-results").replaceChildren(make("p", { class: "hint" }, `Calling ${operation.name} ${count} times…`));
  vscodeApi.postMessage({ type: "loadTest", draft: snapshot(), count });
}

window.addEventListener("message", (event: MessageEvent<HostMessage>) => {
  const message = event.data;
  switch (message.type) {
    case "init":
      model.operations = message.operations;
      model.identities = message.identities;
      model.errorCodes = message.errorCodes;
      model.url = message.url;
      model.projectOpen = message.projectOpen;
      renderIdentities();
      renderOperations();
      renderErrors();
      renderMcp();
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
      if (model.mode === "request") {
        el("panel").replaceChildren(make("pre", { class: "code error" }, message.message));
      } else if (model.mode === "scenario") {
        el("scenario-results").replaceChildren(make("pre", { class: "code error" }, message.message));
      } else if (model.mode === "diff") {
        model.diffError = message.message;
        renderDiff();
      } else if (model.mode === "load") {
        el("load-results").replaceChildren(make("pre", { class: "code error" }, message.message));
      } else {
        el("hint").textContent = message.message;
      }
      updateSend();
      break;
    case "saved":
      model.savedNames = message.names;
      renderSaved();
      renderScenarioPicker();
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
      if (model.mode === "scenario") {
        el("scenario-results").replaceChildren(make("p", { class: "status ok" }, message.message));
      } else {
        el("hint").textContent = message.message;
      }
      break;
    case "scenarios":
      model.scenarioNames = message.names;
      renderScenarioList();
      renderScenarioPicker();
      break;
    case "scenario":
      model.steps = message.steps.map((step) => ({ ...step }));
      model.stepResults = [];
      model.scenarioPassed = null;
      el<HTMLInputElement>("scenario-name").value = message.name;
      renderSteps();
      renderScenarioResults();
      break;
    case "scenarioStep":
      model.stepResults.push({
        index: message.index,
        request: message.request,
        ok: message.ok,
        status: message.status,
        elapsedMs: message.elapsedMs,
        checks: message.checks,
        captured: message.captured,
        problem: message.problem,
      });
      renderScenarioResults();
      break;
    case "scenarioDone":
      model.scenarioPassed = message.passed;
      renderScenarioResults();
      break;
    case "load":
      model.busy = false;
      model.load = message.summary;
      renderLoad();
      break;
    case "diff":
      model.diff = { source: message.source, changes: message.changes };
      model.diffError = "";
      renderDiff();
      break;
    case "streamStarted":
      model.live = { running: true, items: [], note: `Reading ${message.operation} live…` };
      model.tab = "stream";
      renderTab();
      break;
    case "streamItem":
      model.live.items.push({ event: `${message.event} #${message.index}`, data: message.data });
      if (model.tab === "stream") {
        renderTab();
      }
      break;
    case "streamEnd":
      model.live.running = false;
      model.live.note = `${message.reason} ${message.count} item(s).`;
      if (model.tab === "stream") {
        renderTab();
      }
      break;
    case "snapshot":
      model.diffError = "";
      el("diff-results").replaceChildren(make("p", { class: "status ok" }, `Saved ${message.path}. Commit it, then compare with a git ref later.`));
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
el("scenario-open").addEventListener("click", () => {
  const name = el<HTMLSelectElement>("scenario-pick").value;
  if (name !== "") {
    vscodeApi.postMessage({ type: "scenarioLoad", name });
  }
});
el("scenario-run").addEventListener("click", runScenario);
el("scenario-save").addEventListener("click", saveScenario);
el("step-add").addEventListener("click", () => {
  const name = el<HTMLSelectElement>("step-pick").value;
  if (name !== "") {
    model.steps.push({ request: name, checks: "", capture: "" });
    renderSteps();
  }
});
el("diff-run").addEventListener("click", () => {
  model.diffError = "";
  vscodeApi.postMessage({ type: "diff", ref: el<HTMLInputElement>("diff-ref").value.trim() });
});
el("snap-save").addEventListener("click", () => vscodeApi.postMessage({ type: "snapshotSave" }));
el("error-filter").addEventListener("input", (event) => {
  model.errorFilter = (event.target as HTMLInputElement).value;
  renderErrors();
});
el("load-run").addEventListener("click", runLoad);
document.querySelectorAll<HTMLButtonElement>(".modes button").forEach((button) => {
  button.addEventListener("click", () => setMode((button.dataset.mode ?? "request") as Mode));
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
    if (model.mode === "request") {
      send();
    }
  } else if (modifier && event.key.toLowerCase() === "k") {
    event.preventDefault();
    el<HTMLInputElement>("search").focus();
    el<HTMLInputElement>("search").select();
  }
});

vscodeApi.postMessage({ type: "ready" });
renderTab();
})();
