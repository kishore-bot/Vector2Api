
"use strict";
// Texts of the description are data: they are only ever set as text.
const add = (parent, tag, text, kind) => {
  const made = document.createElement(tag);
  if (text !== undefined) made.textContent = text;
  if (kind) made.className = kind;
  return parent.appendChild(made);
};
const at = (id) => document.getElementById(id);
const METHODS = ["get", "put", "post", "delete", "options", "head", "patch", "trace", "query"];
let spec;
const resolve = (schema) => schema && schema.$ref
  ? spec.components.schemas[schema.$ref.split("/").pop()] : schema;
const shape = (parent, name, schema, example) => {
  if (!schema && example === undefined) return;
  add(parent, "h4", name);
  if (schema) add(parent, "pre", JSON.stringify(resolve(schema), null, 2));
  if (example !== undefined) {
    add(parent, "div", "Example", "note");
    add(parent, "pre", JSON.stringify(example, null, 2));
  }
};
// A lock drawn here: nothing is loaded.
const lock = (parent) => {
  const svg = (name, set) => {
    const made = document.createElementNS("http://www.w3.org/2000/svg", name);
    for (const [key, value] of Object.entries(set)) made.setAttribute(key, value);
    return made;
  };
  const drawn = svg("svg", { width: 14, height: 14, viewBox: "0 0 16 16", role: "img", class: "lock",
    "aria-label": "Needs sign-in" });
  drawn.appendChild(svg("path", { d: "M5 7V5a3 3 0 0 1 6 0v2", fill: "none", stroke: "currentColor", "stroke-width": 2 }));
  drawn.appendChild(svg("rect", { x: 3, y: 7, width: 10, height: 8, rx: 1, fill: "currentColor" }));
  parent.appendChild(drawn);
};
const age = (seconds) => seconds % 3600 === 0 ? seconds / 3600 + " h"
  : seconds % 60 === 0 ? seconds / 60 + " min" : seconds + " s";
const needs = (op) => {
  if (!op.security || op.security.length === 0) return "Public";
  const said = op["x-permission"] ? "Needs the permission " + op["x-permission"] : "Needs a signed-in caller";
  return op["x-fresh"] ? said + " and a login at most " + age(op["x-fresh"]) + " old (fresh)" : said;
};
const answers = (box, op) => {
  const codes = Object.keys(op.responses);
  for (const code of codes.filter((code) => code.startsWith("2") || code.startsWith("3"))) {
    const content = op.responses[code].content || {};
    const json = content["application/json"];
    if (json) shape(box, "Answer " + code, json.schema, json.example);
    else if (content["text/event-stream"]) add(box, "p", "The answer " + code + " is a stream of events.");
    else add(box, "p", "Answer " + code + ": " + (Object.keys(content).join(", ") || "no body"));
  }
  const errors = codes.filter((code) => code.startsWith("4") || code.startsWith("5"));
  if (errors.length) add(box, "p", "Errors: " + errors.join(", "), "note");
};
const show = (list, path, method, op) => {
  const box = add(list, "details");
  box.id = op.operationId;
  box.dataset.find = (method + " " + path + " " + op.operationId + " " + (op.summary || "")).toLowerCase();
  const head = add(box, "summary");
  add(head, "span", method.toUpperCase(), "method");
  if (op.security && op.security.length) lock(head);
  add(head, "code", path);
  add(head, "span", "  " + (op.summary || op.operationId), "note");
  if (op.description) add(box, "p", op.description);
  add(box, "p", op.operationId + ". " + needs(op) + ".", "note");
  for (const one of op.parameters || []) {
    add(box, "div", one.in + " " + one.name + (one.required ? " (required) " : " ") + JSON.stringify(one.schema));
  }
  const sent = op.requestBody && op.requestBody.content["application/json"];
  if (sent) shape(box, "Body", sent.schema, sent.example);
  answers(box, op);
  box.addEventListener("toggle", () => {
    if (!box.open) return;
    // The address holds the name of the operation and nothing else.
    history.replaceState(null, "", "#" + encodeURIComponent(box.id));
    if (!box.dataset.tried) {
      box.dataset.tried = "yes";
      tryIt(box, path, method, op);
    }
  });
};
const operations = () => Object.entries(spec.paths).flatMap(([path, item]) => [
  ...METHODS.filter((method) => item[method]).map((method) => [path, method, item[method]]),
  ...Object.entries(item.additionalOperations || {}).map(([method, op]) => [path, method, op]),
]);
const group = (list, name, about) => {
  const made = add(list, "section");
  add(made, "h2", name);
  if (about) add(made, "p", about, "note");
  return made;
};
const draw = (list) => {
  list.textContent = "";
  const all = operations();
  for (const tag of spec.tags || []) {
    const made = group(list, tag.name, tag.description);
    for (const [path, method, op] of all) if (op.tags[0] === tag.name) show(made, path, method, op);
  }
  const calls = Object.entries(spec.webhooks || {});
  if (!calls.length) return;
  const made = group(list, "Webhooks", "What this app sends to the addresses that listen.");
  for (const [name, item] of calls) {
    const box = add(made, "details");
    box.id = "webhook." + name;
    box.dataset.find = ("webhook " + name + " " + item.post.summary).toLowerCase();
    const head = add(box, "summary");
    add(head, "code", name);
    add(head, "span", "  " + item.post.summary, "note");
    add(box, "p", item.post.description);
    const body = item.post.requestBody.content["application/json"].schema;
    shape(box, "Body", body);
    shape(box, "data", body.properties.data);
  }
};
const find = (wanted) => {
  for (const section of at("list").children) {
    let left = 0;
    for (const box of section.querySelectorAll("details")) {
      box.hidden = !box.dataset.find.includes(wanted);
      if (!box.hidden) left += 1;
    }
    section.hidden = left === 0;
  }
};
const follow = () => {
  const box = location.hash && at(decodeURIComponent(location.hash.slice(1)));
  if (!box || box.tagName !== "DETAILS") return;
  box.open = true;
  box.scrollIntoView();
};
const load = async () => {
  const answer = await fetch("openapi.json", { credentials: "same-origin" });
  if (!answer.ok) throw new Error("status " + answer.status);
  spec = await answer.json();
  document.title = spec.info.title;
  at("title").textContent = spec.info.title + " " + spec.info.version;
  at("about").textContent = spec.info.description || "";
  draw(at("list"));
  offer();
  at("find").addEventListener("input", (event) => find(event.target.value.toLowerCase()));
  addEventListener("hashchange", follow);
  follow();
};
