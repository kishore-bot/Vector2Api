// The page of Vector Studio. Strict CSP: no remote scripts, scripts only by nonce,
// styles only from the extension's own files.

export interface PageOptions {
  cspSource: string;
  nonce: string;
  scriptUri: string;
  styleUri: string;
}

export function studioHtml(options: PageOptions): string {
  const csp = [
    "default-src 'none'",
    `img-src ${options.cspSource} data:`,
    `style-src ${options.cspSource}`,
    `script-src 'nonce-${options.nonce}'`,
  ].join("; ");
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
      <div id="operations" class="stack" role="listbox" aria-label="Operations"></div>
      <h3>Saved</h3>
      <div id="saved" class="stack"></div>
      <h3>History</h3>
      <div id="history" class="stack"></div>
    </aside>

    <section class="pane build" aria-label="Request">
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
    </section>

    <section class="pane answer" aria-label="Response">
      <div id="status" class="status">No response yet</div>
      <div class="tabs" role="tablist">
        <button role="tab" data-tab="body" aria-selected="true">Body</button>
        <button role="tab" data-tab="timing" aria-selected="false">Timing</button>
        <button role="tab" data-tab="sql" aria-selected="false">SQL</button>
        <button role="tab" data-tab="events" aria-selected="false">Events</button>
        <button role="tab" data-tab="jobs" aria-selected="false">Jobs</button>
        <button role="tab" data-tab="trace" aria-selected="false">Trace</button>
      </div>
      <div id="panel" class="panel" role="tabpanel"></div>
    </section>
  </div>
  <script nonce="${options.nonce}" src="${options.scriptUri}"></script>
</body>
</html>
`;
}
