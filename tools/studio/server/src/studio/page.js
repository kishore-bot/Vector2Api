// Sends events to the extension and puts in the HTML that comes back.
// eslint-disable-next-line no-undef
const api = acquireVsCodeApi();
const byId = (id) => document.getElementById(id);

addEventListener("click", (event) => {
  const button = event.target.closest("button[data-act]");
  if (button) api.postMessage({ type: button.dataset.act, route: button.dataset.route });
});

addEventListener("submit", (event) => {
  event.preventDefault();
  const form = event.target;
  const fields = {};
  for (const field of form.querySelectorAll("[name]")) fields[field.name] = field.value;
  const identity = form.querySelector("[data-identity]").value;
  api.postMessage({ type: "send", route: form.dataset.route, identity, fields });
});

byId("filter").addEventListener("input", (event) => api.postMessage({ type: "filter", text: event.target.value }));

addEventListener("keydown", (event) => {
  if ((event.ctrlKey || event.metaKey) && event.key === "Enter") {
    document.querySelector("form")?.requestSubmit();
  } else if ((event.ctrlKey || event.metaKey) && event.key === "k") {
    byId("filter").focus();
  } else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
    const routes = [...document.querySelectorAll("button.route")];
    const at = routes.indexOf(document.activeElement);
    if (at < 0 && document.activeElement !== byId("filter")) return;
    routes[at + (event.key === "ArrowDown" ? 1 : -1)]?.focus();
  } else {
    return;
  }
  event.preventDefault();
});

addEventListener("message", ({ data }) => {
  if (data.focus) byId(data.focus)?.focus();
  const region = byId(data.region);
  if (region) region.innerHTML = data.html;
});
