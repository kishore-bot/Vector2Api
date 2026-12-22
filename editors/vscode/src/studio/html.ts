// The page of Vector Studio. Strict CSP: no remote scripts, scripts only by nonce,
// styles only from the extension's own files.

export interface PageOptions {
  cspSource: string;
  nonce: string;
  scriptUri: string;
  styleUri: string;
}

const MODES: Array<[string, string]> = [
  ["request", "Request"],
  ["scenario", "Scenario"],
  ["diff", "API diff"],
  ["errors", "Errors"],
  ["mcp", "MCP"],
  ["load", "Load test"],
];

const TABS: Array<[string, string]> = [
  ["body", "Body"],
  ["timing", "Timing"],
  ["sql", "SQL"],
  ["events", "Events"],
  ["jobs", "Jobs"],
  ["trace", "Trace"],
  ["stream", "Stream"],
];

export function studioHtml(options: PageOptions): string {
  const csp = [
    "default-src 'none'",
    `img-src ${options.cspSource} data:`,
    `style-src ${options.cspSource}`,
    `script-src 'nonce-${options.nonce}'`,
  ].join("; ");
  const modeButtons = MODES.map(
    ([id, label], index) =>
      `<button role="tab" type="button" data-mode="${id}" aria-selected="${index === 0}">${label}</button>`,
  ).join("\n        ");
  const tabButtons = TABS.map(
    ([id, label]) => `<button role="tab" type="button" data-tab="${id}" aria-selected="${id === "body"}">${label}</button>`,
  ).join("\n        ");
  return `<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="UTF-8">
  <meta http-equiv="Content-Security-Policy" content="${csp}">
  <meta name="viewport" content="width=device-width, initial-scale=1.0">
  <title>Vector Studio</title>
  <link rel="stylesheet" href="${options.styleUri}">
</head>
<body>
  <div class="studio">
    <aside class="pane list" aria-label="Operations">
      <input id="search" type="search" placeholder="Search operations (Ctrl+K)" aria-label="Search operations" autocomplete="off">
      <h3>Operations</h3>
      <div id="operations" class="stack" role="listbox" aria-label="Operations"></div>
      <h3>Saved requests</h3>
      <div id="saved" class="stack"></div>
      <h3>Scenarios</h3>
      <div id="scenarios" class="stack"></div>
      <h3>History</h3>
      <div id="history" class="stack"></div>
    </aside>

    <section class="pane build" aria-label="Work area">
      <nav class="modes" role="tablist" aria-label="Views">
        ${modeButtons}
      </nav>

      <div id="mode-request" class="mode">
        <header>
          <div id="title" class="title">Pick an operation</div>
          <div id="meta" class="meta"></div>
        </header>
        <div class="row">
          <label>Call as
            <select id="identity"></select>
          </label>
          <label>Transport
            <select id="transport">
              <option value="http3">HTTP/3</option>
              <option value="http2" disabled>HTTP/2 (not yet)</option>
              <option value="grpc" disabled>gRPC (not yet)</option>
              <option value="graphql" disabled>GraphQL (not yet)</option>
            </select>
          </label>
        </div>
        <div id="fields" class="fields"></div>
        <label class="body-label">Body (JSON)
          <textarea id="body" spellcheck="false" rows="10" placeholder="{ }"></textarea>
        </label>
        <div class="actions">
          <button id="send" type="button" title="Ctrl+Enter">Send</button>
          <input id="saveName" type="text" placeholder="request name" aria-label="Request name" autocomplete="off">
          <button id="save" type="button" class="secondary">Save to .vector/requests</button>
        </div>
        <p id="hint" class="hint"></p>
      </div>

      <div id="mode-scenario" class="mode" hidden>
        <p class="hint">A scenario runs saved requests in order. Each step can check the answer and keep values for the next step: write <code>orderId = id</code> under Capture, and use <code>{{orderId}}</code> in a saved request.</p>
        <div class="row">
          <label>Scenario name
            <input id="scenario-name" type="text" placeholder="checkout" autocomplete="off">
          </label>
          <label>Open
            <select id="scenario-pick"></select>
          </label>
        </div>
        <div class="actions">
          <button id="scenario-open" type="button" class="secondary">Open</button>
          <button id="scenario-run" type="button">Run scenario</button>
          <button id="scenario-save" type="button" class="secondary">Save to .vector/scenarios</button>
        </div>
        <div class="row">
          <label>Add a saved request
            <select id="step-pick"></select>
          </label>
          <button id="step-add" type="button" class="secondary">Add step</button>
        </div>
        <ol id="steps" class="steps"></ol>
        <div id="scenario-results" class="results"></div>
      </div>

      <div id="mode-diff" class="mode" hidden>
        <p class="hint">Compare the app now with a snapshot of its API. Save a snapshot, commit it, and compare with a git ref later, for example HEAD~1.</p>
        <div class="row">
          <label>Compare with (git ref, empty for the saved snapshot)
            <input id="diff-ref" type="text" placeholder="HEAD~1" autocomplete="off">
          </label>
        </div>
        <div class="actions">
          <button id="diff-run" type="button">Compare</button>
          <button id="snap-save" type="button" class="secondary">Save snapshot now</button>
        </div>
        <div id="diff-results" class="results"></div>
      </div>

      <div id="mode-errors" class="mode" hidden>
        <p class="hint">The error codes the framework sends, with the HTTP status and what each means. Which of them an operation sends depends on its code.</p>
        <input id="error-filter" type="search" placeholder="Filter codes" aria-label="Filter error codes" autocomplete="off">
        <div id="error-list" class="results"></div>
      </div>

      <div id="mode-mcp" class="mode" hidden>
        <p class="hint">How an AI agent sees this app through MCP. An operation with mcp=False is not offered to agents.</p>
        <div id="mcp-summary" class="meta"></div>
        <div id="mcp-list" class="results"></div>
      </div>

      <div id="mode-load" class="mode" hidden>
        <p class="hint">Calls the selected operation many times with the chosen values and reports the errors and the p50 and p95 call times.</p>
        <div class="row">
          <label>Calls (1 to 1000)
            <input id="load-count" type="number" min="1" max="1000" value="100">
          </label>
        </div>
        <div class="actions">
          <button id="load-run" type="button">Run load test</button>
        </div>
        <div id="load-results" class="results"></div>
      </div>
    </section>

    <section class="pane answer" aria-label="Response">
      <div id="status" class="status">No response yet</div>
      <div class="tabs" role="tablist">
        ${tabButtons}
      </div>
      <div id="panel" class="panel" role="tabpanel"></div>
    </section>
  </div>
  <script nonce="${options.nonce}" src="${options.scriptUri}"></script>
</body>
</html>
`;
}
