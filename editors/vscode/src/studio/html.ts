// The page of Vector Studio. Strict CSP: no remote resources, scripts only by nonce,
// styles only from the extension's own files, and no inline styles.

export interface PageOptions {
  cspSource: string;
  nonce: string;
  scriptUri: string;
  styleUri: string;
  mediaUri: string; // the extension's media folder, for the logo
}

const MODES: Array<[string, string]> = [
  ["request", "Request"],
  ["scenario", "Scenario"],
  ["diff", "API diff"],
  ["errors", "Errors"],
  ["mcp", "MCP"],
  ["load", "Load test"],
  ["logs", "Logs"],
];

const TABS: Array<[string, string]> = [
  ["body", "Body"],
  ["headers", "Headers"],
  ["timing", "Timing"],
  ["sql", "SQL"],
  ["events", "Events"],
  ["jobs", "Jobs"],
  ["trace", "Trace"],
  ["stream", "Stream"],
];

function tabList(items: Array<[string, string]>, attribute: string, first: string, panel: string): string {
  return items
    .map(
      ([id, label]) =>
        `<button role="tab" type="button" id="btn-${attribute}-${id}" data-${attribute}="${id}" aria-controls="${panel}" aria-selected="${id === first}" tabindex="${id === first ? 0 : -1}">${label}</button>`,
    )
    .join("\n        ");
}

export function contentSecurityPolicy(cspSource: string, nonce: string): string {
  return [
    "default-src 'none'",
    `img-src ${cspSource} data:`,
    `style-src ${cspSource}`,
    `font-src ${cspSource}`,
    `script-src 'nonce-${nonce}'`,
    "connect-src 'none'",
    "form-action 'none'",
    "base-uri 'none'",
    "frame-src 'none'",
  ].join("; ");
}

export function studioHtml(options: PageOptions): string {
  const csp = contentSecurityPolicy(options.cspSource, options.nonce);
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
  <div class="shell">
  <header class="topbar" aria-label="App and server">
    <div class="brand">
      <img class="mark" src="${options.mediaUri}/mark.svg" alt="" width="22" height="22">
      <img class="wordmark wordmark-light" src="${options.mediaUri}/logo.png" alt="Vector2API" height="18">
      <img class="wordmark wordmark-dark" src="${options.mediaUri}/logo-dark.png" alt="Vector2API" height="18">
      <span class="brand-sep" aria-hidden="true"></span>
      <span class="studio-name">Studio</span>
      <span id="app-name" class="app-name"></span>
      <span id="app-flavor" class="flavor" title="Flavor that Run uses"></span>
    </div>
    <div class="server" role="status" aria-live="polite">
      <span id="server-dot" class="dot phase-stopped" aria-hidden="true"></span>
      <span id="server-phase" class="phase">Stopped</span>
      <code id="server-url" class="server-url"></code>
      <span id="server-protocol" class="proto"></span>
      <span id="server-where" class="where"></span>
    </div>
    <div class="quick" role="toolbar" aria-label="Quick actions">
      <button id="q-run" type="button" class="primary run" title="Start the app (vector dev) and show its logs">▶ Run</button>
      <button id="q-stop" type="button" class="danger" title="Stop the app" hidden>■ Stop</button>
      <button id="q-restart" type="button" class="secondary" title="Stop and start again" hidden>↻ Restart</button>
      <button id="q-check" type="button" class="secondary" title="vector check: find mistakes without starting the app">✓ Check</button>
      <button id="q-build" type="button" class="secondary" title="vector build --native: write .vector/native/app.manifest">⚡ Build native</button>
      <button id="q-logs" type="button" class="secondary" title="Live logs">≡ Logs</button>
      <button id="q-search" type="button" class="secondary search-button" title="Search everything (Ctrl+K)">⌕ Search <kbd>Ctrl K</kbd></button>
    </div>
  </header>
  <div id="strip" class="strip" aria-label="Live numbers of the running app">
    <div class="metric m-rps"><span class="metric-label">req/s</span><span id="mx-rps" class="metric-value">–</span></div>
    <div class="metric m-p99"><span class="metric-label">p99</span><span id="mx-p99" class="metric-value">–</span></div>
    <div class="metric m-err"><span class="metric-label">errors</span><span id="mx-err" class="metric-value">–</span></div>
    <div class="metric m-flight"><span class="metric-label">in flight</span><span id="mx-flight" class="metric-value">–</span></div>
    <div class="metric m-workers"><span class="metric-label">workers</span><span id="mx-workers" class="metric-value">–</span></div>
    <div id="spark" class="spark" aria-hidden="true"></div>
    <div id="strip-note" class="strip-note"></div>
  </div>
  <section id="setup" class="setup-card" role="alert" hidden>
    <div class="setup-icon" aria-hidden="true">!</div>
    <div class="setup-text">
      <h2 id="setup-title"></h2>
      <p id="setup-detail"></p>
      <p id="setup-hint" class="hint"></p>
      <div id="setup-actions" class="actions"></div>
    </div>
  </section>
  <div class="studio" id="studio">
    <aside class="pane explorer" aria-label="Routes">
      <div class="explorer-head">
        <span class="explorer-title">Routes</span>
        <span id="counts" class="counts"></span>
      </div>
      <div class="search-box">
        <input id="search" type="search" placeholder="Filter routes" aria-label="Filter routes" autocomplete="off" spellcheck="false">
      </div>
      <div id="routes" class="routes" role="tree" aria-label="Routes by unit"></div>
      <div id="native-note" class="native-note"></div>
      <details class="section" open>
        <summary>History</summary>
        <div id="history" class="stack"></div>
      </details>
      <details class="section">
        <summary>Saved requests</summary>
        <div id="saved" class="stack"></div>
      </details>
      <details class="section">
        <summary>Scenarios</summary>
        <div id="scenarios" class="stack"></div>
      </details>
    </aside>

    <main class="pane work" aria-label="Work area">
      <nav class="modes" role="tablist" aria-label="Views">
        ${tabList(MODES, "mode", "request", "work-area")}
      </nav>

      <div id="work-area">
      <div id="mode-request" class="mode" role="tabpanel" aria-labelledby="btn-mode-request">
        <div id="empty" class="empty">
          <p class="empty-title">Pick a route</p>
          <p class="hint">Use the search on the left, or the arrow keys and Enter. Ctrl+Enter sends.</p>
        </div>
        <div id="request" class="request" hidden>
          <header class="op-head">
            <div class="op-title">
              <h1 id="title"></h1>
              <div id="chips" class="chips"></div>
            </div>
            <div class="op-actions">
              <button id="goto" type="button" class="ghost" title="Open the code of this route">Go to code</button>
              <button id="curl" type="button" class="ghost" title="Copy this request as a curl command">Copy curl</button>
            </div>
          </header>

          <div class="address">
            <span id="address-method" class="method"></span>
            <code id="address-url" class="address-url"></code>
            <button id="send" type="button" class="primary" title="Send (Ctrl+Enter)">Send</button>
          </div>

          <div class="row">
            <label class="field">Call as
              <select id="identity"></select>
            </label>
            <label class="field">Transport
              <select id="transport">
                <option value="http3">HTTP/3</option>
                <option value="http2" disabled>HTTP/2 (not yet)</option>
                <option value="grpc" disabled>gRPC (not yet)</option>
                <option value="graphql" disabled>GraphQL (not yet)</option>
              </select>
            </label>
          </div>

          <section id="params-section" class="block" aria-labelledby="params-title">
            <h2 id="params-title">Parameters</h2>
            <div id="fields" class="params"></div>
          </section>

          <section id="body-section" class="block" aria-labelledby="body-title">
            <div class="block-head">
              <h2 id="body-title">JSON body</h2>
              <div class="block-actions">
                <button id="body-required" type="button" class="ghost small" title="Start again from the required fields">Required fields</button>
                <button id="body-all" type="button" class="ghost small" title="Fill in every field of the body">All fields</button>
                <button id="body-format" type="button" class="ghost small" title="Format the JSON">Format</button>
              </div>
            </div>
            <code id="body-shape" class="shape"></code>
            <textarea id="body" spellcheck="false" rows="10" placeholder="{ }" aria-labelledby="body-title"></textarea>
          </section>

          <p id="answer-shape" class="hint"></p>

          <div class="save-row">
            <input id="saveName" type="text" placeholder="request name" aria-label="Request name" autocomplete="off">
            <button id="save" type="button" class="secondary">Save to .vector/requests</button>
          </div>
          <p id="hint" class="hint" role="status"></p>
          <p id="schema-source" class="hint subtle"></p>
        </div>
      </div>

      <div id="mode-scenario" class="mode" role="tabpanel" aria-labelledby="btn-mode-scenario" hidden>
        <p class="hint">A scenario runs saved requests in order. Each step can check the answer and keep values for the next step: write <code>orderId = id</code> under Capture, and use <code>{{orderId}}</code> in a saved request.</p>
        <div class="row">
          <label class="field">Scenario name
            <input id="scenario-name" type="text" placeholder="checkout" autocomplete="off">
          </label>
          <label class="field">Open
            <select id="scenario-pick"></select>
          </label>
        </div>
        <div class="actions">
          <button id="scenario-open" type="button" class="secondary">Open</button>
          <button id="scenario-run" type="button" class="primary">Run scenario</button>
          <button id="scenario-save" type="button" class="secondary">Save to .vector/scenarios</button>
        </div>
        <div class="row">
          <label class="field">Add a saved request
            <select id="step-pick"></select>
          </label>
          <button id="step-add" type="button" class="secondary">Add step</button>
        </div>
        <ol id="steps" class="steps"></ol>
        <div id="scenario-results" class="results"></div>
      </div>

      <div id="mode-diff" class="mode" role="tabpanel" aria-labelledby="btn-mode-diff" hidden>
        <p class="hint">Compare the app now with a snapshot of its API. Save a snapshot, commit it, and compare with a git ref later, for example HEAD~1.</p>
        <div class="row">
          <label class="field">Compare with (git ref, empty for the saved snapshot)
            <input id="diff-ref" type="text" placeholder="HEAD~1" autocomplete="off">
          </label>
        </div>
        <div class="actions">
          <button id="diff-run" type="button" class="primary">Compare</button>
          <button id="snap-save" type="button" class="secondary">Save snapshot now</button>
        </div>
        <div id="diff-results" class="results"></div>
      </div>

      <div id="mode-errors" class="mode" role="tabpanel" aria-labelledby="btn-mode-errors" hidden>
        <p class="hint">The error codes the framework sends, with the HTTP status and what each means. Which of them an operation sends depends on its code.</p>
        <input id="error-filter" type="search" placeholder="Filter codes" aria-label="Filter error codes" autocomplete="off">
        <div id="error-list" class="results"></div>
      </div>

      <div id="mode-mcp" class="mode" role="tabpanel" aria-labelledby="btn-mode-mcp" hidden>
        <p class="hint">How an AI agent sees this app through MCP. An operation with mcp=False is not offered to agents.</p>
        <div id="mcp-summary" class="meta"></div>
        <div id="mcp-list" class="results"></div>
      </div>

      <div id="mode-load" class="mode" role="tabpanel" aria-labelledby="btn-mode-load" hidden>
        <p class="hint">Calls the selected operation many times with the chosen values and reports the errors and the p50 and p95 call times.</p>
        <div class="row">
          <label class="field">Calls (1 to 1000)
            <input id="load-count" type="number" min="1" max="1000" value="100">
          </label>
        </div>
        <div class="actions">
          <button id="load-run" type="button" class="primary">Run load test</button>
        </div>
        <div id="load-results" class="results"></div>
      </div>

      <div id="mode-logs" class="mode logs-mode" role="tabpanel" aria-labelledby="btn-mode-logs" hidden>
        <div class="log-tools" role="toolbar" aria-label="Log filters">
          <div class="levels" role="group" aria-label="Levels">
            <button type="button" class="lvl lvl-error" data-level="error" aria-pressed="true">error <span class="lvl-count" data-count="error">0</span></button>
            <button type="button" class="lvl lvl-warn" data-level="warn" aria-pressed="true">warn <span class="lvl-count" data-count="warn">0</span></button>
            <button type="button" class="lvl lvl-info" data-level="info" aria-pressed="true">info <span class="lvl-count" data-count="info">0</span></button>
            <button type="button" class="lvl lvl-debug" data-level="debug" aria-pressed="true">debug <span class="lvl-count" data-count="debug">0</span></button>
          </div>
          <select id="log-scope" aria-label="Unit or route"></select>
          <div class="log-search">
            <input id="log-search" type="search" placeholder="Search logs" aria-label="Search logs" autocomplete="off" spellcheck="false">
            <button id="log-regex" type="button" class="toggle" aria-pressed="false" title="Regular expression">.*</button>
          </div>
          <span id="log-matches" class="hint"></span>
          <div class="log-actions">
            <button id="log-follow" type="button" class="toggle" aria-pressed="true" title="Keep the newest line in view">Follow</button>
            <button id="log-copy" type="button" class="secondary small" title="Copy the shown lines">Copy</button>
            <button id="log-clear" type="button" class="secondary small" title="Clear the logs">Clear</button>
            <button id="log-wide" type="button" class="toggle" aria-pressed="false" title="Use the full width">⤢ Full width</button>
          </div>
        </div>
        <p id="log-note" class="hint"></p>
        <div id="log-list" class="log-list" role="log" aria-live="off" tabindex="0"></div>
      </div>
      </div>
    </main>

    <section class="pane answer" aria-label="Response">
      <div class="answer-head">
        <span id="status" class="status-pill" role="status">No response yet</span>
        <span id="answer-time" class="answer-meta"></span>
        <span id="answer-size" class="answer-meta"></span>
      </div>
      <div class="tabs" role="tablist" aria-label="Response views">
        ${tabList(TABS, "tab", "body", "panel")}
      </div>
      <div id="panel" class="panel" role="tabpanel" tabindex="0"></div>
    </section>
  </div>
  <div id="palette" class="palette-backdrop" hidden>
    <div class="palette" role="dialog" aria-modal="true" aria-label="Search everything">
      <input id="palette-input" type="text" placeholder="Search routes, units, models, history, saved, logs… (> for actions)" autocomplete="off" spellcheck="false" role="combobox" aria-expanded="true" aria-controls="palette-list" aria-autocomplete="list">
      <div id="palette-list" class="palette-list" role="listbox" aria-label="Results"></div>
      <div class="palette-foot hint">↑ ↓ to move · Enter to open · Esc to close · <code>&gt;</code> actions only</div>
    </div>
  </div>
  </div>
  <script nonce="${options.nonce}" src="${options.scriptUri}"></script>
</body>
</html>
`;
}
