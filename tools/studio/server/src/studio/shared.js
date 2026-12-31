// What the page of Vector Studio and the side panel both need.
// eslint-disable-next-line no-undef
const api = acquireVsCodeApi();
const byId = (id) => document.getElementById(id);
const still = () => document.body.classList.contains("vscode-reduce-motion");

// Light runs out from where a button is pressed.
addEventListener("pointerdown", ({ target, clientX, clientY }) => {
  const button = target.closest("button");
  if (!button || still()) return;
  const box = button.getBoundingClientRect();
  button.style.setProperty("--x", `${clientX - box.left}px`);
  button.style.setProperty("--y", `${clientY - box.top}px`);
  button.classList.remove("wave");
  void button.offsetWidth;
  button.classList.add("wave");
});
addEventListener("animationend", ({ target }) => target.classList.remove("wave"));

// The light on the glass comes from the pointer, once for each frame.
let lit = false;
addEventListener("pointermove", ({ clientX, clientY }) => {
  if (lit || still()) return;
  lit = true;
  requestAnimationFrame(() => {
    lit = false;
    document.body.style.setProperty("--lx", (1 - (clientX / innerWidth) * 2).toFixed(2));
    document.body.style.setProperty("--ly", (1 - (clientY / innerHeight) * 2).toFixed(2));
  });
}, { passive: true });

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
