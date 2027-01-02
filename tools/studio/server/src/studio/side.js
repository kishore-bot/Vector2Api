// The side panel: a click is a command of the extension or a place in a file.
addEventListener("click", ({ target }) => {
  const found = target.closest("[data-do], [data-tab], [data-file]");
  if (!found) return;
  const { do: command, value, tab, file, line } = found.dataset;
  if (command) api.postMessage({ command, value });
  else if (tab !== undefined) api.postMessage({ tab });
  else api.postMessage({ file, line: Number(line) });
});

addEventListener("message", ({ data, origin }) => {
  if (origin !== window.origin) return;
  if (data.side !== undefined) put(byId("side"), data.side);
});

// The parts rise once, not again with each change.
setTimeout(() => document.body.classList.remove("fresh"), 700);
