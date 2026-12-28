// "Try it": one request to this app from the form of an operation.
const MOST_SHOWN = 65536;
const sample = (schema, depth = 0) => {
  const one = resolve(schema) || {};
  if (one.examples) return one.examples[0];
  if (one.default !== undefined) return one.default;
  if (one.enum) return one.enum[0];
  if (one.const !== undefined) return one.const;
  if (one.anyOf) return sample(one.anyOf[0], depth);
  const type = Array.isArray(one.type) ? one.type[0] : one.type;
  if (type === "object" && depth < 4) {
    return Object.fromEntries((one.required || []).map((key) => [key, sample(one.properties[key], depth + 1)]));
  }
  return { object: {}, array: [], string: "", integer: one.minimum || 0, number: one.minimum || 0,
    boolean: false }[type] ?? null;
};
const field = (form, id, text, type) => {
  const label = add(form, "label", text);
  label.htmlFor = id;
  const input = add(form, type === "textarea" ? "textarea" : "input");
  input.id = id;
  if (type !== "textarea") input.type = type || "text";
  input.spellcheck = false;
  return input;
};
// The parts of a form route, or the text of a JSON body.
const bodyFields = (form, op) => {
  const content = (op.requestBody && op.requestBody.content) || {};
  const json = content["application/json"];
  if (json) {
    const input = field(form, op.operationId + ".body", "Body", "textarea");
    input.value = JSON.stringify(json.example !== undefined ? json.example : sample(json.schema), null, 2);
    return () => [input.value, "application/json"];
  }
  const parts = content["multipart/form-data"];
  if (!parts) return () => [undefined, null];
  const inputs = Object.entries(resolve(parts.schema).properties || {}).map(([name, schema]) => {
    const many = schema.type === "array";
    const file = (many ? schema.items : schema).format === "binary";
    const input = field(form, op.operationId + ".part." + name, name, file ? "file" : "text");
    input.multiple = file && many;
    return [name, input];
  });
  const plain = !!content["application/x-www-form-urlencoded"];
  return () => {
    const sent = plain ? new URLSearchParams() : new FormData();
    for (const [name, input] of inputs) {
      if (input.type === "file") for (const file of input.files) sent.append(name, file);
      else if (input.value !== "") sent.append(name, input.value);
    }
    return [sent, null];
  };
};
const read = async (answer, out) => {
  const head = answer.status + " " + answer.statusText + "\n"
    + [...answer.headers].map(([name, value]) => name + ": " + value).join("\n") + "\n\n";
  out.textContent = head;
  if (!answer.body) return;
  const reader = answer.body.pipeThrough(new TextDecoderStream()).getReader();
  let shown = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) return;
    out.textContent += value.slice(0, MOST_SHOWN - shown);
    shown += value.length;
    if (shown >= MOST_SHOWN) {
      out.textContent += "\n(cut here)";
      await reader.cancel();
      return;
    }
  }
};
const tryIt = (box, path, method, op) => {
  const form = add(box, "form");
  add(form, "h4", "Try it");
  const inputs = [];
  for (const one of op.parameters || []) {
    if (one.in === "cookie") {
      add(form, "p", "Cookie " + one.name + ": the browser sends the one that it has.", "note");
      continue;
    }
    const input = field(form, op.operationId + "." + one.in + "." + one.name,
      one.name + " (" + one.in + (one.required ? ", required)" : ")"));
    input.required = !!one.required;
    inputs.push([one, input]);
  }
  const body = bodyFields(form, op);
  const send = add(form, "button", "Send");
  send.type = "submit";
  const stop = add(form, "button", "Stop");
  stop.type = "button";
  stop.hidden = true;
  const out = add(form, "pre");
  out.hidden = true;
  out.setAttribute("aria-live", "polite");
  let running = null;
  stop.addEventListener("click", () => running && running.abort());
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    if (running) running.abort();
    const mine = running = new AbortController();
    out.hidden = false;
    out.textContent = "Sending.";
    stop.hidden = false;
    try {
      let filled = path;
      const query = new URLSearchParams();
      const sent = headers();
      for (const [one, input] of inputs) {
        if (one.in === "path") filled = filled.replace("{" + one.name + "}", () => encodeURIComponent(input.value));
        else if (input.value === "") continue;
        else if (one.in === "header") sent[one.name] = input.value;
        else if (resolve(one.schema).type === "array") for (const item of input.value.split(",")) query.append(one.name, item);
        else query.append(one.name, input.value);
      }
      const [content, media] = body();
      if (media) sent["content-type"] = media;
      // Only this app: the policy of the page lets it call no other one.
      // "./" so that a path such as /v1:batch is never read as a scheme.
      const address = "./" + filled.slice(1) + (query.size ? "?" + query : "");
      const answer = await fetch(address, { method: method.toUpperCase(), headers: sent, body: content,
        credentials: "same-origin", signal: mine.signal });
      await read(answer, out);
      if (answer.status === 401) authorize();
    } catch (error) {
      out.textContent += "\n" + (error.name === "AbortError" ? "Stopped." : "Not sent: " + error.message);
    }
    if (running === mine) stop.hidden = true;
  });
};
load().catch((error) => {
  at("list").textContent = "The description cannot be read: " + error.message;
});
