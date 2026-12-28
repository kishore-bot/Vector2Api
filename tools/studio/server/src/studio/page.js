// Sends events to the extension and puts in the HTML that comes back.
// eslint-disable-next-line no-undef
const api = acquireVsCodeApi();
const byId = (id) => document.getElementById(id);

const tabs = () => [...document.querySelectorAll("[role=tab]")];

function select(name) {
  for (const tab of tabs()) {
    const chosen = tab.dataset.tab === name;
    tab.setAttribute("aria-selected", String(chosen));
    tab.tabIndex = chosen ? 0 : -1;
    byId(`panel-${tab.dataset.tab}`).hidden = !chosen;
  }
  // Only the chosen tab is kept fresh.
  api.postMessage({ type: "tab", name });
}

// A button, or a part of a drawing: all its data goes along.
addEventListener("click", (event) => {
  const tab = event.target.closest("[role=tab]");
  if (tab) return select(tab.dataset.tab);
  const found = event.target.closest("[data-act]");
  if (!found) return;
  const { act, key, toggle, ...data } = found.dataset;
  if (toggle) {
    const on = byId("loglines").classList.toggle(toggle);
    found.setAttribute("aria-pressed", String(on));
  }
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
  const identity = form.querySelector("[data-identity]").value;
  api.postMessage({ type: "send", route: form.dataset.route, identity, fields });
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
  if (focused?.getAttribute("role") === "tab" && ["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) {
    const all = tabs();
    const next = { Home: 0, End: all.length - 1 }[event.key] ?? all.indexOf(focused) + (event.key === "ArrowRight" ? 1 : -1);
    const tab = all[(next + all.length) % all.length];
    select(tab.dataset.tab);
    tab.focus();
  } else if (command && event.key === "Enter") {
    if (!byId("panel-routes").hidden) document.querySelector("#form form")?.requestSubmit();
    else if (!byId("panel-advisor").hidden) byId("ask")?.requestSubmit();
  } else if (command && event.key === "k") {
    select("routes");
    byId("filter").focus();
  } else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
    const step = event.key === "ArrowDown" ? 1 : -1;
    const items = [...document.querySelectorAll("button.item")];
    if (items.includes(focused)) return move(items, event, step);
    const routes = [...document.querySelectorAll("button.route:not(.item)")];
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
  const follow = atEnd(list);
  list.insertAdjacentHTML("beforeend", html);
  while (list.childElementCount > limit) list.firstElementChild.remove();
  if (follow) list.scrollTop = list.scrollHeight;
}

// A changed region keeps the focus: on the same control, else on the region.
function put(region, html) {
  const held = region.contains(document.activeElement) ? document.activeElement : null;
  const [name, value] = held?.dataset.key
    ? ["data-key", held.dataset.key]
    : held?.dataset.route
      ? ["data-route", held.dataset.route]
      : ["name", held?.getAttribute("name")];
  region.innerHTML = html;
  if (!held) return;
  const again = value ? region.querySelector(`[${name}="${CSS.escape(value)}"]`) : null;
  (again ?? region).focus();
}

addEventListener("message", ({ data }) => {
  if (data.tab) select(data.tab);
  if (data.fill) byId(data.fill).value = data.value;
  if (data.fill === "question") byId("question").focus();
  if (data.focus_key) document.querySelector(`[data-key="${data.focus_key}"]`)?.focus();
  if (data.append) append(byId(data.append), data.html, data.limit);
  if (data.focus) {
    select("routes");
    byId(data.focus)?.focus();
  }
  const region = byId(data.region);
  if (region) put(region, data.html);
  if (region && data.follow) region.scrollTop = region.scrollHeight;
});
