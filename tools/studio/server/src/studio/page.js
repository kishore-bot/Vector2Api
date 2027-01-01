// The page of Vector Studio: sends events and puts in the HTML that comes back.
const tabs = () => [...document.querySelectorAll("[role=tab]")];
// The tabs with live numbers, and their pause button.
const pauses = { app: "apppause", inspect: "inspectpause" };
const held = new Set();
// The last call that was sent: "Debug again" sends it once more.
let sent;

// The first press of a button that cannot be undone only asks.
function sure(button) {
  if (!button.dataset.sure) return true;
  const words = button.textContent;
  if (words === button.dataset.sure) {
    button.blur();
    return true;
  }
  button.textContent = button.dataset.sure;
  button.addEventListener("blur", () => (button.textContent = words), { once: true });
  button.focus();
  return false;
}

// F6 goes to the next part of the page, Shift+F6 to the one before.
function part(step) {
  const panel = document.querySelector(".panel:not([hidden])");
  const parts = [document.querySelector("[role=tab][aria-selected=true]"), ...panel.querySelectorAll(":scope > :not([data-view]), :scope > [data-view]:not([hidden]) > *")];
  const open = parts.filter((one) => one.getClientRects().length && !one.classList.contains("reader") && one.innerHTML);
  const at = open.findIndex((one) => one.contains(document.activeElement));
  const next = open[(at + step + open.length) % open.length];
  if (!next.matches("[role=tab], [tabindex]")) next.tabIndex = -1;
  next.focus();
}

function select(name) {
  document.body.dataset.tab = name;
  for (const [at, tab] of tabs().entries()) {
    const chosen = tab.dataset.tab === name;
    if (chosen) {
      // The drop behind the tabs glides to the chosen one.
      tab.parentElement.style.setProperty("--at", at);
      tab.scrollIntoView({ block: "nearest", inline: "nearest" });
      byId("title").textContent = tab.textContent;
      byId("about").textContent = tab.dataset.about;
    }
    tab.setAttribute("aria-selected", String(chosen));
    tab.tabIndex = chosen ? 0 : -1;
    byId(`panel-${tab.dataset.tab}`).hidden = !chosen;
  }
  // With reduced motion the numbers stand still until the reader asks.
  if (pauses[name] && still() && !held.has(name)) {
    held.add(name);
    byId(pauses[name]).click();
  }
  // Only the chosen tab is kept fresh.
  api.postMessage({ type: "tab", name, zone: -new Date().getTimezoneOffset() });
}

// The rows of a table are sorted, searched and opened here: they are all in the page.
function sort(button) {
  const head = button.closest("th");
  const down = head.getAttribute("aria-sort") === "ascending";
  const body = head.closest("table").tBodies[0];
  for (const one of head.parentElement.children) one.removeAttribute("aria-sort");
  head.setAttribute("aria-sort", down ? "descending" : "ascending");
  const word = (row) => row.cells[head.cellIndex].textContent;
  const rows = [...body.rows].sort((a, b) => word(a).localeCompare(word(b), undefined, { numeric: true }));
  body.append(...(down ? rows.reverse() : rows));
}

function record(row) {
  const table = row.closest("table");
  const aside = row.closest(".beside").querySelector(".record");
  const same = row.getAttribute("aria-current") === "true";
  for (const one of table.tBodies[0].rows) one.removeAttribute("aria-current");
  aside.hidden = same;
  if (same) return;
  row.setAttribute("aria-current", "true");
  const list = document.createElement("dl");
  for (const [at, cell] of [...row.cells].entries()) {
    const [name, value] = [document.createElement("dt"), document.createElement("dd")];
    // Values of the app: always as text.
    name.textContent = table.tHead.rows[0].cells[at].querySelector("b").textContent;
    value.textContent = cell.textContent;
    list.append(name, value);
  }
  aside.replaceChildren(list);
}

addEventListener("input", ({ target }) => {
  if (!target.dataset.find) return;
  const words = target.value.toLowerCase();
  const rows = [...target.closest(".sheet").querySelectorAll("[data-row]")];
  for (const row of rows) row.hidden = !row.textContent.toLowerCase().includes(words);
  byId("dbcount").textContent = `${rows.filter((row) => !row.hidden).length} of ${rows.length} rows shown`;
});

// A button, or a part of a drawing: all its data goes along.
addEventListener("click", (event) => {
  const tab = event.target.closest("[role=tab]");
  if (tab) return select(tab.dataset.tab);
  const head = event.target.closest("[data-sort]");
  if (head) return sort(head);
  const row = event.target.closest("[data-row]");
  // Marking text in a row does not open it.
  if (row && !String(getSelection())) return record(row);
  const found = event.target.closest("[data-act]");
  if (!found) return;
  const { act, key, toggle, flip, sure: asks, ...data } = found.dataset;
  if (!sure(found)) return;
  if (toggle) {
    // The button knows its own state: App and Logs pause apart from each other.
    const on = found.getAttribute("aria-pressed") !== "true";
    byId("loglines").classList.toggle(toggle, on);
    found.setAttribute("aria-pressed", String(on));
  }
  // A button that stays pressed and changes nothing in the page itself.
  if (flip) found.setAttribute("aria-pressed", String(found.getAttribute("aria-pressed") !== "true"));
  if (act) api.postMessage({ type: act, ...data });
});

addEventListener("submit", (event) => {
  event.preventDefault();
  const form = event.target;
  if (form.dataset.ask) {
    const type = event.submitter?.dataset.send ?? "chat_ask";
    const question = byId("question");
    api.postMessage({ type, question: question.value });
    if (type === "chat_ask") question.value = "";
    return;
  }
  const fields = {};
  for (const field of form.querySelectorAll("[name]")) fields[field.name] = field.value;
  // A form that is an action of the page: its fields go with it.
  if (form.dataset.post) return api.postMessage({ type: form.dataset.post, do: form.dataset.do, ...fields });
  const identity = form.querySelector("[data-identity]").value;
  sent = { type: "send", route: form.dataset.route, identity, fields };
  api.postMessage(sent);
});

byId("filter").addEventListener("input", (event) => api.postMessage({ type: "filter", text: event.target.value }));
byId("query").addEventListener("input", (event) => api.postMessage({ type: "log_query", text: event.target.value }));
// Enter, or leaving the box: the query is one to offer again.
byId("query").addEventListener("change", (event) => api.postMessage({ type: "log_query", text: event.target.value, keep: true }));

function move(list, event, step) {
  const at = list.indexOf(document.activeElement);
  if (at >= 0) list[(at + step + list.length) % list.length].focus();
  event.preventDefault();
}

addEventListener("keydown", (event) => {
  const command = event.ctrlKey || event.metaKey;
  const focused = document.activeElement;
  if (focused?.getAttribute("role") === "tab" && ["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "Home", "End"].includes(event.key)) {
    const all = tabs();
    const next = { Home: 0, End: all.length - 1 }[event.key] ?? all.indexOf(focused) + (["ArrowRight", "ArrowDown"].includes(event.key) ? 1 : -1);
    const tab = all[(next + all.length) % all.length];
    select(tab.dataset.tab);
    tab.focus();
  } else if (focused?.dataset.row && ["Enter", " "].includes(event.key)) {
    record(focused);
  } else if (event.key === "F6") {
    part(event.shiftKey ? -1 : 1);
  } else if (command && event.key === "Enter") {
    if (!byId("panel-routes").hidden) document.querySelector("#form form")?.requestSubmit();
    else if (!byId("panel-advisor").hidden) byId("ask")?.requestSubmit();
  } else if (command && event.key === "k") {
    select("routes");
    byId("filter").focus();
  } else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
    const step = event.key === "ArrowDown" ? 1 : -1;
    if (focused?.dataset.row) return move([...document.querySelectorAll("[data-row]:not([hidden])")], event, step);
    const items = [...document.querySelectorAll("button.item")];
    if (items.includes(focused)) return move(items, event, step);
    const routes = [...document.querySelectorAll("#routes button.route")];
    const at = routes.indexOf(focused);
    if (at < 0 && focused !== byId("filter")) return;
    routes[at + step]?.focus();
  } else {
    return;
  }
  event.preventDefault();
});

const atEnd = (list) => list.scrollTop + list.clientHeight >= list.scrollHeight - 4;

// New lines go to the end, so scroll, selection and focus stay. The list follows
// only when it was at the end.
function append(list, html, limit) {
  const follow = atEnd(list) && !still();
  list.querySelector(".empty")?.remove();
  list.insertAdjacentHTML("beforeend", html);
  while (list.childElementCount > limit) list.firstElementChild.remove();
  if (follow) list.scrollTop = list.scrollHeight;
}

// VS Code hands its messages on from the same origin. From anywhere else nothing is taken.
addEventListener("message", ({ data, origin }) => {
  if (origin !== window.origin) return;
  if (data.again && sent?.route === data.again) api.postMessage(sent);
  if (data.tab) select(data.tab);
  if (data.view) {
    for (const view of document.querySelectorAll("[data-view]")) view.hidden = view.dataset.view !== data.view;
    for (const one of document.querySelectorAll("[data-part]")) one.setAttribute("aria-pressed", String(one.dataset.part === data.view));
  }
  if (data.fill) byId(data.fill).value = data.value;
  if (data.fill === "question") byId("question").focus();
  if (data.focus_key) document.querySelector(`[data-key="${data.focus_key}"]`)?.focus();
  if (data.append) append(byId(data.append), data.html, data.limit);
  if (data.focus) {
    select("routes");
    byId(data.focus)?.focus();
  }
  const region = byId(data.region);
  // The talk follows the answer only while its end is in sight.
  const chat = region?.closest(".chat");
  const end = chat && atEnd(chat);
  if (region) put(region, data.html);
  if (end) chat.scrollTop = chat.scrollHeight;
  if (region && data.follow && !still()) region.scrollTop = region.scrollHeight;
});

// Only now a tab that was asked for can be chosen.
api.postMessage({ type: "ready" });
