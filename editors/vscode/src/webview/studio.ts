// Vector Studio page script. Runs inside the webview, not in the extension host.
// Builds every node with textContent, never innerHTML, so text from the app cannot
// inject markup. Talks to the host only through the messages in ../studio/protocol.

// Bundled into one plain script by esbuild (see package.json), so the page can import the core
// modules. The type aliases below keep the message types in one place.
import { formatBytes, groupByUnit, previewTarget } from "../core/explorer";
import { jsonPieces, statusKind, statusText } from "../core/jsonview";
import { eventRows, sqlRows, timingRows, traceRows } from "../core/pulse";
import { parseSse } from "../core/sse";
type HostMessage = import("../studio/protocol").HostMessage;
type SavedDraft = import("../studio/protocol").SavedDraft;
type StepDraft = import("../studio/protocol").StepDraft;
type StudioIdentity = import("../studio/protocol").StudioIdentity;
type StudioOperation = import("../studio/protocol").StudioOperation;
type StudioSchema = import("../studio/protocol").StudioSchema;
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

type Tab = "body" | "headers" | "timing" | "sql" | "events" | "jobs" | "trace" | "stream";
type Mode = "request" | "scenario" | "diff" | "errors" | "mcp" | "load";
const HISTORY_LIMIT = 30;

interface Answer {
  operation: string;
  status: number;
  elapsedMs: number;
  headers: Array<[string, string]>;
  body: unknown;
  pulse: PulseRecord | null;
  pulseNote: string;
}

// One call, with the request as it was sent, so a click brings back both. In memory only.
interface HistoryItem {
  id: number;
  at: string;
  draft: SavedDraft;
  answer: Answer;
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

interface Draft extends SavedDraft {
  edited: boolean; // the body was typed or loaded: a schema that arrives later does not replace it
}

interface Model {
  operations: StudioOperation[];
  identities: StudioIdentity[];
  errorCodes: ErrorCodeInfo[];
  schemas: Record<string, StudioSchema>;
  schemaSource: string;
  schemaNote: string;
  url: string;
  projectOpen: boolean;
  loadProblem: string;
  native: { source: string; parts: string[] };
  selected: string | null;
  focused: string | null; // the route row that holds the keyboard focus
  collapsed: Set<string>; // units folded in the explorer
  drafts: Map<string, Draft>;
  filter: string;
  history: HistoryItem[];
  historyId: number;
  tab: Tab;
  mode: Mode;
  response: Answer | null;
  busy: boolean;
  sentDraft: SavedDraft | null;
  savedNames: string[];
  scenarioNames: string[];
  steps: StepDraft[];
  stepResults: StepResult[];
  scenarioPassed: boolean | null;
  diff: { source: string; changes: OperationChange[] } | null;
  diffError: string;
  load: LoadSummary | null;
  errorFilter: string;
  live: { running: boolean; pending: boolean; items: Array<{ event: string; data: string }>; note: string };
}

const model: Model = {
  operations: [],
  identities: [],
  errorCodes: [],
  schemas: {},
  schemaSource: "",
  schemaNote: "",
  url: "",
  projectOpen: false,
  loadProblem: "",
  native: { source: "", parts: [] },
  selected: null,
  focused: null,
  collapsed: new Set(),
  drafts: new Map(),
  filter: "",
  history: [],
  historyId: 0,
  tab: "body",
  mode: "request",
  response: null,
  busy: false,
  sentDraft: null,
  savedNames: [],
  scenarioNames: [],
  steps: [],
  stepResults: [],
  scenarioPassed: null,
  diff: null,
  diffError: "",
  load: null,
  errorFilter: "",
  live: { running: false, pending: false, items: [], note: "" },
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

function draftOf(name: string): Draft {
  let draft = model.drafts.get(name);
  if (!draft) {
    draft = { operation: name, values: {}, body: "", identity: null, edited: false };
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
  } catch (error) {
    return `The body is not valid JSON: ${(error as Error).message}`;
  }
}

function ms(value: number | null): string {
  return value === null ? "" : `${value.toFixed(1)} ms`;
}

function methodBadge(method: string): HTMLElement {
  return make("span", { class: `method m-${method.toLowerCase()}` }, method);
}

function runsChip(operation: StudioOperation, long: boolean): HTMLElement {
  const runs = operation.runsIn;
  const text = long ? (runs.rust ? "Rust · no Python" : runs.known ? "Needs Python" : "Python?") : runs.rust ? "Rust" : "Py";
  return make("span", { class: `chip ${runs.rust ? "chip-rust" : "chip-python"}`, title: runs.reason }, text);
}

// Arrow keys move along the buttons of a tab list; the chosen one is the only Tab stop.
function tabKeys(list: HTMLElement, choose: (button: HTMLButtonElement) => void): void {
  list.addEventListener("keydown", (event) => {
    const buttons = [...list.querySelectorAll<HTMLButtonElement>("button[role=tab]")];
    const at = buttons.indexOf(document.activeElement as HTMLButtonElement);
    if (at < 0) {
      return;
    }
    const moves: Record<string, number> = { ArrowRight: at + 1, ArrowLeft: at - 1, Home: 0, End: buttons.length - 1 };
    if (!(event.key in moves)) {
      return;
    }
    event.preventDefault();
    const next = buttons[(moves[event.key] + buttons.length) % buttons.length];
    next.focus();
    choose(next);
  });
}

function markTabs(selector: string, attribute: string, value: string): void {
  document.querySelectorAll<HTMLButtonElement>(selector).forEach((button) => {
    const on = button.dataset[attribute] === value;
    button.setAttribute("aria-selected", String(on));
    button.tabIndex = on ? 0 : -1;
  });
}

// ---- mode bar --------------------------------------------------------------

function setMode(mode: Mode): void {
  model.mode = mode;
  markTabs(".modes button", "mode", mode);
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

// ---- route explorer (left pane) ---------------------------------------------

function explorable(operation: StudioOperation) {
  return { ...operation, rust: operation.runsIn.rust };
}

function renderCounts(): void {
  const rust = model.operations.filter((operation) => operation.runsIn.rust).length;
  el("counts").textContent = model.operations.length === 0
    ? ""
    : `${model.operations.length} routes · ${rust} in Rust`;
}

function renderBanner(): void {
  const banner = el("banner");
  banner.hidden = model.loadProblem === "";
  banner.textContent = model.loadProblem === "" ? "" : `The app did not load: ${model.loadProblem}. The routes are from the last load that worked.`;
}

function renderNativeNote(): void {
  const box = el("native-note");
  box.replaceChildren();
  if (model.operations.length === 0) {
    return;
  }
  const check = make("button", { type: "button", class: "ghost small", title: "Run vector build --native --flavor dev into a temporary file" }, "Check with vector build --native");
  check.addEventListener("click", () => {
    check.disabled = true;
    check.textContent = "Checking…";
    vscodeApi.postMessage({ type: "nativeCheck" });
  });
  box.append(check);
  if (model.native.source !== "") {
    box.append(make("p", { class: "hint subtle" }, `Reasons from ${model.native.source}.`));
  }
  if (model.native.parts.length > 0) {
    const list = make("ul", { class: "native-parts", "aria-label": "Parts that run Python" });
    for (const part of model.native.parts) {
      list.append(make("li", {}, part));
    }
    box.append(make("p", { class: "hint" }, "Also needs Python:"), list);
  }
}

// The rows that keyboard moves go through, in page order: unit headers and routes.
function treeRows(): HTMLElement[] {
  return [...el("routes").querySelectorAll<HTMLElement>("[data-row]")];
}

function focusRow(row: HTMLElement | undefined): void {
  if (!row) {
    return;
  }
  for (const other of treeRows()) {
    other.tabIndex = -1;
  }
  row.tabIndex = 0;
  row.focus();
  model.focused = row.dataset.row ?? null;
}

function renderRoutes(): void {
  const list = el("routes");
  const hadFocus = list.contains(document.activeElement);
  list.replaceChildren();
  const groups = groupByUnit(model.operations.map(explorable), model.filter);
  const searching = model.filter.trim() !== "";
  for (const group of groups) {
    const open = searching || !model.collapsed.has(group.unit);
    const header = make("button", {
      type: "button",
      class: "unit",
      role: "treeitem",
      "aria-expanded": String(open),
      "data-row": `unit:${group.unit}`,
      tabindex: "-1",
    });
    header.append(
      make("span", { class: "twisty", "aria-hidden": "true" }, open ? "▾" : "▸"),
      make("span", { class: "unit-name" }, group.unit),
      make("span", { class: "unit-count" }, String(group.items.length)),
    );
    header.addEventListener("click", () => toggleUnit(group.unit));
    const children = make("div", { role: "group", class: "unit-routes" });
    children.hidden = !open;
    for (const operation of group.items) {
      const row = make("button", {
        type: "button",
        class: "route",
        role: "treeitem",
        "aria-selected": String(operation.name === model.selected),
        "data-row": `op:${operation.name}`,
        "data-name": operation.name,
        tabindex: "-1",
        title: `${operation.name}\n${operation.runsIn.reason}`,
      });
      const label = make("span", { class: "route-text" });
      label.append(make("span", { class: "path" }, operation.path), make("span", { class: "name" }, operation.name.split(".").pop() ?? operation.name));
      row.append(methodBadge(operation.method), label);
      if (operation.streams) {
        row.append(make("span", { class: "chip" }, "stream"));
      }
      row.append(runsChip(operation, false));
      row.addEventListener("click", () => select(operation.name));
      children.append(row);
    }
    list.append(header, children);
  }
  if (groups.length === 0) {
    list.append(make("p", { class: "hint" }, model.projectOpen ? "No route matches." : "Open a folder with vector.toml."));
  }
  // One Tab stop in the tree: the focused row, the selected route, or the first row.
  const rows = treeRows();
  const keep = rows.find((row) => row.dataset.row === model.focused)
    ?? rows.find((row) => row.dataset.row === `op:${model.selected}`)
    ?? rows[0];
  if (keep) {
    keep.tabIndex = 0;
    if (hadFocus) {
      keep.focus();
    }
  }
}

function toggleUnit(unit: string): void {
  if (model.collapsed.has(unit)) {
    model.collapsed.delete(unit);
  } else {
    model.collapsed.add(unit);
  }
  model.focused = `unit:${unit}`;
  renderRoutes();
}

// Selecting does not rebuild the tree, so the focus stays where it is.
function markSelected(): void {
  for (const row of el("routes").querySelectorAll<HTMLElement>(".route")) {
    row.setAttribute("aria-selected", String(row.dataset.name === model.selected));
  }
}

function treeKeys(event: KeyboardEvent): void {
  const rows = treeRows().filter((row) => !(row.parentElement as HTMLElement).hidden);
  const active = document.activeElement as HTMLElement;
  const at = rows.indexOf(active);
  if (at < 0) {
    return;
  }
  const row = rows[at];
  const id = row.dataset.row ?? "";
  switch (event.key) {
    case "ArrowDown":
      event.preventDefault();
      focusRow(rows[Math.min(rows.length - 1, at + 1)]);
      return;
    case "ArrowUp":
      event.preventDefault();
      if (at === 0) {
        el("search").focus();
      } else {
        focusRow(rows[at - 1]);
      }
      return;
    case "Home":
      event.preventDefault();
      focusRow(rows[0]);
      return;
    case "End":
      event.preventDefault();
      focusRow(rows[rows.length - 1]);
      return;
    case "ArrowLeft":
      event.preventDefault();
      if (id.startsWith("unit:")) {
        if (row.getAttribute("aria-expanded") === "true") {
          toggleUnit(id.slice(5));
        }
      } else {
        const unit = model.operations.find((item) => `op:${item.name}` === id)?.unit;
        focusRow(rows.find((item) => item.dataset.row === `unit:${unit}`));
      }
      return;
    case "ArrowRight":
      event.preventDefault();
      if (id.startsWith("unit:") && row.getAttribute("aria-expanded") === "false") {
        toggleUnit(id.slice(5));
      }
      return;
    default:
      return;
  }
}

function renderHistory(): void {
  const list = el("history");
  list.replaceChildren();
  for (const item of model.history) {
    const button = make("button", { type: "button", class: "history-item", title: "Open this request and its answer again" });
    const operation = model.operations.find((entry) => entry.name === item.draft.operation);
    button.append(
      make("span", { class: `status-dot ${statusKind(item.answer.status)}` }, String(item.answer.status)),
      operation ? methodBadge(operation.method) : make("span"),
      make("span", { class: "name" }, item.draft.operation),
      make("span", { class: "subtle" }, `${item.answer.elapsedMs.toFixed(0)} ms · ${item.at}`),
    );
    button.addEventListener("click", () => openHistory(item));
    list.append(button);
  }
  if (model.history.length === 0) {
    list.append(make("p", { class: "hint" }, "Calls you send show here."));
  }
}

function openHistory(item: HistoryItem): void {
  model.drafts.set(item.draft.operation, { ...item.draft, values: { ...item.draft.values }, edited: true });
  select(item.draft.operation);
  model.response = item.answer;
  showAnswerHead(item.answer);
  renderTab();
}

function renderSaved(): void {
  const list = el("saved");
  list.replaceChildren();
  for (const name of model.savedNames) {
    const button = make("button", { type: "button", class: "history-item", "data-name": name });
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
    const button = make("button", { type: "button", class: "history-item", "data-name": name });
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

// ---- request panel ---------------------------------------------------------

function renderChips(operation: StudioOperation): void {
  const chips = el("chips");
  chips.replaceChildren(make("span", { class: "chip" }, operation.access));
  chips.append(runsChip(operation, true));
  if (operation.declared) {
    chips.append(make("span", { class: "chip", title: "Declared with query(Model) in the unit" }, `declared · ${operation.declared}`));
  }
  if (operation.streams) {
    chips.append(make("span", { class: "chip" }, "stream"));
  }
  if (operation.mcp) {
    chips.append(make("span", { class: "chip", title: "Offered to AI agents through MCP" }, "MCP"));
  }
}

function renderAddress(): void {
  const operation = current();
  if (!operation) {
    return;
  }
  const draft = draftOf(operation.name);
  el("address-method").className = `method m-${operation.method.toLowerCase()}`;
  el("address-method").textContent = operation.method;
  const target = previewTarget(operation.path, operation.params.path, operation.params.query.map((item) => item.name), draft.values);
  el("address-url").textContent = `${model.url.replace(/\/+$/, "")}${target}`;
}

function renderFields(operation: StudioOperation, draft: Draft): void {
  const fields = el("fields");
  fields.replaceChildren();
  const schema = model.schemas[operation.name];
  const types = new Map((schema?.params ?? []).map((param) => [`${param.in}:${param.name}`, param.type]));
  const inputs: Array<[string, "path" | "query", boolean]> = [
    ...operation.params.path.map((name): [string, "path" | "query", boolean] => [name, "path", true]),
    ...operation.params.query.map((item): [string, "path" | "query", boolean] => [item.name, "query", !item.optional]),
  ];
  for (const [name, place, required] of inputs) {
    const row = make("label", { class: "param" });
    const head = make("span", { class: "param-name" });
    head.append(make("span", {}, name), make("span", { class: "param-in" }, place));
    if (required) {
      head.append(make("span", { class: "param-required", title: "required" }, "required"));
    }
    const input = make("input", {
      type: "text",
      "data-name": name,
      autocomplete: "off",
      spellcheck: "false",
      placeholder: types.get(`${place}:${name}`) ?? (required ? "required" : "optional"),
    });
    input.value = draft.values[name] ?? "";
    input.addEventListener("input", () => {
      draft.values[name] = input.value;
      renderAddress();
      updateSend();
    });
    row.append(head, input);
    fields.append(row);
  }
  el("params-section").hidden = inputs.length === 0;
  el("body-section").hidden = !operation.params.body;
}

function renderBodyShape(operation: StudioOperation): void {
  const schema = model.schemas[operation.name];
  el("body-shape").textContent = schema?.bodyText ?? "";
  el("body-shape").hidden = !schema || schema.bodyText === "";
  el("answer-shape").textContent = schema && schema.answerText !== "" ? `Answer: ${schema.answerText}` : "";
  el<HTMLButtonElement>("body-required").disabled = !schema || schema.sampleRequired === "";
  el<HTMLButtonElement>("body-all").disabled = !schema || schema.sampleAll === "";
}

// A body that nobody typed starts from the schema's required fields. An update starts with
// only its required fields (such as version), so Send does not overwrite data by accident.
function prefill(operation: StudioOperation, draft: Draft): void {
  const schema = model.schemas[operation.name];
  if (!operation.params.body || draft.edited || draft.body.trim() !== "" || !schema) {
    return;
  }
  draft.body = schema.sampleRequired;
}

function select(name: string): void {
  const operation = model.operations.find((item) => item.name === name);
  if (!operation) {
    return;
  }
  model.selected = name;
  const draft = draftOf(name);
  prefill(operation, draft);
  el("empty").hidden = true;
  el("request").hidden = false;
  el("title").textContent = operation.name;
  el("goto").hidden = !operation.hasSource;
  renderChips(operation);
  renderFields(operation, draft);
  renderBodyShape(operation);
  el<HTMLTextAreaElement>("body").value = draft.body;
  el<HTMLSelectElement>("identity").value = draft.identity ?? "";
  renderAddress();
  markSelected();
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
  const badBody = operation.params.body ? bodyProblem(draft.body) : undefined;
  sendButton.disabled = model.busy || !model.projectOpen || missing.length > 0 || badBody !== undefined;
  sendButton.textContent = model.busy ? "Sending…" : "Send";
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
  // A route without a body sends none, even when the text box still holds one.
  return { operation: draft.operation, values: { ...draft.values }, body: operation.params.body ? draft.body : "", identity: draft.identity };
}

function setBody(text: string): void {
  const operation = current();
  if (!operation) {
    return;
  }
  const draft = draftOf(operation.name);
  draft.body = text;
  draft.edited = true;
  el<HTMLTextAreaElement>("body").value = text;
  updateSend();
}

function renderSchemaSource(): void {
  const parts = [];
  if (model.schemaSource !== "") {
    parts.push(`Shapes from ${model.schemaSource}.`);
  }
  if (model.schemaNote !== "") {
    parts.push(model.schemaNote);
  }
  el("schema-source").textContent = parts.join(" ");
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
  status.className = `status-pill ${kind}`.trim();
  if (kind === "" || text === "Error") {
    el("answer-time").textContent = "";
    el("answer-size").textContent = "";
  }
}

function bodyText(body: unknown): string {
  if (body === undefined) {
    return "";
  }
  return typeof body === "string" ? body : JSON.stringify(body, null, 2);
}

function showAnswerHead(answer: Answer): void {
  setStatus(statusText(answer.status), statusKind(answer.status));
  el("answer-time").textContent = `${answer.elapsedMs.toFixed(1)} ms`;
  const size = new TextEncoder().encode(bodyText(answer.body)).length;
  el("answer-size").textContent = formatBytes(size);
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

function jsonBlock(text: string): HTMLElement {
  const pre = make("pre", { class: "code json" });
  for (const piece of jsonPieces(text)) {
    pre.append(piece.kind === "plain" ? document.createTextNode(piece.text) : make("span", { class: `j-${piece.kind}` }, piece.text));
  }
  return pre;
}

function renderBody(panel: HTMLElement): void {
  const response = model.response;
  if (!response) {
    panel.append(make("p", { class: "hint" }, "Send a request to see the answer here."));
    return;
  }
  const text = bodyText(response.body);
  const tools = make("div", { class: "panel-tools" });
  const copy = make("button", { type: "button", class: "ghost small" }, "Copy body");
  copy.addEventListener("click", () => {
    void navigator.clipboard?.writeText(text).then(
      () => (copy.textContent = "Copied"),
      () => (copy.textContent = "Copy failed"),
    );
  });
  tools.append(copy);
  panel.append(tools);
  if (text === "") {
    panel.append(make("p", { class: "hint" }, "The answer has no body."));
    return;
  }
  panel.append(typeof response.body === "string" ? make("pre", { class: "code" }, text) : jsonBlock(text));
}

function renderHeaders(panel: HTMLElement): void {
  const response = model.response;
  if (!response) {
    panel.append(make("p", { class: "hint" }, "No answer yet."));
    return;
  }
  if (response.headers.length === 0) {
    panel.append(make("p", { class: "hint" }, "No headers. An older vector CLI does not report them: update it."));
    return;
  }
  const table = make("table", { class: "headers" });
  const head = make("tr");
  head.append(make("th", { scope: "col" }, "Name"), make("th", { scope: "col" }, "Value"));
  table.append(head);
  for (const [name, value] of response.headers) {
    const row = make("tr");
    row.append(make("td", { class: "header-name" }, name), make("td", {}, value));
    table.append(row);
  }
  panel.append(table);
}

function renderTab(): void {
  const panel = el("panel");
  panel.replaceChildren();
  markTabs(".tabs button", "tab", model.tab);
  const response = model.response;
  if (model.tab === "body") {
    renderBody(panel);
    return;
  }
  if (model.tab === "headers") {
    renderHeaders(panel);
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
      model.live = { running: true, pending: true, items: [], note: "Opening…" };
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

function showResponse(message: Extract<HostMessage, { type: "response" }>): void {
  const answer: Answer = {
    operation: message.operation,
    status: message.status,
    elapsedMs: message.elapsedMs,
    headers: message.headers,
    body: message.body,
    pulse: null,
    pulseNote: "Reading Pulse…",
  };
  model.response = answer;
  const draft = model.sentDraft ?? { operation: message.operation, values: {}, body: "", identity: null };
  model.historyId += 1;
  model.history.unshift({ id: model.historyId, at: new Date().toLocaleTimeString(), draft, answer });
  model.history = model.history.slice(0, HISTORY_LIMIT);
  renderHistory();
  showAnswerHead(answer);
  renderTab();
}

// ---- events ----------------------------------------------------------------

function send(): void {
  if (el<HTMLButtonElement>("send").disabled || model.mode !== "request") {
    return;
  }
  model.busy = true;
  model.sentDraft = snapshot();
  updateSend();
  setStatus("Sending…", "");
  vscodeApi.postMessage({
    type: "send",
    draft: model.sentDraft,
    transport: el<HTMLSelectElement>("transport").value,
  });
}

function saveDraft(): void {
  const name = el<HTMLInputElement>("saveName").value.trim();
  if (name === "") {
    el("hint").textContent = "Give the request a name first.";
    el("saveName").focus();
    return;
  }
  vscodeApi.postMessage({ type: "save", name, draft: snapshot() });
}

// A stream that was asked for but refused (no token, cancelled, no certificate) must not leave
// Start switched off.
function endPendingStream(message: string): void {
  if (model.live.pending) {
    model.live = { running: false, pending: false, items: [], note: message };
    if (model.tab === "stream") {
      renderTab();
    }
  }
}

window.addEventListener("message", (event: MessageEvent<HostMessage>) => {
  const message = event.data;
  switch (message.type) {
    case "init": {
      model.operations = message.operations;
      model.identities = message.identities;
      model.errorCodes = message.errorCodes;
      model.url = message.url;
      model.projectOpen = message.projectOpen;
      model.loadProblem = message.loadProblem;
      model.native = message.native;
      renderIdentities();
      renderCounts();
      renderBanner();
      renderRoutes();
      renderNativeNote();
      renderErrors();
      renderMcp();
      if (model.selected !== null && current()) {
        select(model.selected);
      } else if (model.selected !== null) {
        model.selected = null;
        el("empty").hidden = false;
        el("request").hidden = true;
      }
      updateSend();
      break;
    }
    case "schemas": {
      model.schemas = message.byName;
      model.schemaSource = message.source;
      model.schemaNote = message.note;
      renderSchemaSource();
      const operation = current();
      if (operation) {
        const draft = draftOf(operation.name);
        prefill(operation, draft);
        renderFields(operation, draft);
        renderBodyShape(operation);
        el<HTMLTextAreaElement>("body").value = draft.body;
        updateSend();
      }
      break;
    }
    case "response":
      model.busy = false;
      showResponse(message);
      updateSend();
      break;
    case "pulse":
      if (model.response && model.response.operation === message.operation) {
        model.response.pulse = message.pulse;
        model.response.pulseNote = message.note;
        if (model.tab !== "body" && model.tab !== "headers") {
          renderTab();
        }
      }
      break;
    case "error":
      model.busy = false;
      setStatus("Error", "err");
      endPendingStream(message.message);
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
        model.drafts.set(message.draft.operation, {
          ...message.draft,
          values: { ...message.draft.values },
          edited: message.name !== "",
        });
        select(message.draft.operation);
        if (message.name !== "") {
          el<HTMLInputElement>("saveName").value = message.name;
        }
      }
      if (message.name === "") {
        // Call in Vector Studio: show the route in the tree and put the focus on its first field.
        model.filter = "";
        el<HTMLInputElement>("search").value = "";
        renderRoutes();
        el("request").querySelector<HTMLInputElement>("#fields input, #body")?.focus();
      }
      break;
    case "notice":
      endPendingStream(message.message);
      if (message.message.startsWith("vector build --native") || message.message.includes("run without Python")) {
        renderNativeNote();
        el("native-note").append(make("p", { class: "hint" }, message.message));
      } else if (model.mode === "scenario") {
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
      model.live = { running: true, pending: false, items: [], note: `Reading ${message.operation} live…` };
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
      model.live.pending = false;
      model.live.note = `${message.reason} ${message.count} item(s).`;
      if (model.tab === "stream") {
        renderTab();
      }
      break;
    case "snapshot":
      model.diffError = "";
      el("diff-results").replaceChildren(make("p", { class: "status ok" }, `${message.note} Compare with a git ref once it is committed.`));
      break;
    default:
      break;
  }
});

// ---- wiring ----------------------------------------------------------------

el("send").addEventListener("click", send);
el("save").addEventListener("click", saveDraft);
el("goto").addEventListener("click", () => {
  if (model.selected) {
    vscodeApi.postMessage({ type: "goTo", operation: model.selected });
  }
});
el("curl").addEventListener("click", () => {
  if (current()) {
    vscodeApi.postMessage({ type: "copyCurl", draft: snapshot() });
  }
});
el("body-required").addEventListener("click", () => setBody(model.schemas[model.selected ?? ""]?.sampleRequired ?? ""));
el("body-all").addEventListener("click", () => setBody(model.schemas[model.selected ?? ""]?.sampleAll ?? ""));
el("body-format").addEventListener("click", () => {
  const text = el<HTMLTextAreaElement>("body").value;
  if (bodyProblem(text) === undefined && text.trim() !== "") {
    setBody(JSON.stringify(JSON.parse(text), null, 2));
  }
});
el("identity").addEventListener("change", () => {
  const operation = current();
  if (operation) {
    draftOf(operation.name).identity = el<HTMLSelectElement>("identity").value || null;
  }
});
el("body").addEventListener("input", () => {
  const operation = current();
  if (operation) {
    draftOf(operation.name).edited = true;
  }
  updateSend();
});
el("search").addEventListener("input", (event) => {
  model.filter = (event.target as HTMLInputElement).value;
  renderRoutes();
});
el("search").addEventListener("keydown", (event) => {
  if (event.key === "ArrowDown") {
    event.preventDefault();
    const rows = treeRows();
    focusRow(rows.find((row) => row.dataset.row?.startsWith("op:")) ?? rows[0]);
  } else if (event.key === "Enter") {
    // Enter in the search opens the first route that matches.
    const first = treeRows().find((row) => row.dataset.row?.startsWith("op:"));
    if (first?.dataset.name) {
      event.preventDefault();
      select(first.dataset.name);
    }
  } else if (event.key === "Escape" && model.filter !== "") {
    event.preventDefault();
    (event.target as HTMLInputElement).value = "";
    model.filter = "";
    renderRoutes();
  }
});
el("routes").addEventListener("keydown", treeKeys);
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
const modeBar = document.querySelector<HTMLElement>(".modes");
const tabBar = document.querySelector<HTMLElement>(".tabs");
document.querySelectorAll<HTMLButtonElement>(".modes button").forEach((button) => {
  button.addEventListener("click", () => setMode((button.dataset.mode ?? "request") as Mode));
});
document.querySelectorAll<HTMLButtonElement>(".tabs button").forEach((button) => {
  button.addEventListener("click", () => {
    model.tab = (button.dataset.tab ?? "body") as Tab;
    renderTab();
  });
});
if (modeBar) {
  tabKeys(modeBar, (button) => setMode((button.dataset.mode ?? "request") as Mode));
}
if (tabBar) {
  tabKeys(tabBar, (button) => {
    model.tab = (button.dataset.tab ?? "body") as Tab;
    renderTab();
  });
}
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

renderHistory();
renderTab();
vscodeApi.postMessage({ type: "ready" });
})();
