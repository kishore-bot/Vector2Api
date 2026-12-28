// Who calls. The token is in these variables and nowhere else: never in the
// storage of the browser, a cookie that the page writes, the address or a log.
let token = null;
let refresh = null;
// "token", "password" or "cookie": how the caller signed in.
let signed = null;
const headers = () => token ? { authorization: "Bearer " + token } : {};
const signedAs = (how, what) => {
  signed = how;
  at("who").textContent = how ? what : "";
  at("signout").hidden = !how;
};
const asJson = async (path, body) => fetch(path, { method: "POST", credentials: "same-origin",
  headers: { "content-type": "application/json", ...headers() }, body: JSON.stringify(body) });
const refusal = async (answer) => {
  const body = await answer.json().catch(() => ({}));
  const said = (body.error && body.error.message) || body.detail || body.message || "";
  return "Refused with " + answer.status + ". " + said;
};
const authorize = () => {
  const dialog = at("signin");
  if (!dialog.open) dialog.showModal();
};
const forget = () => {
  for (const id of ["token", "password", "code"]) at(id).value = "";
  at("said").textContent = "";
};
const offer = () => {
  const login = spec["x-login"] || {};
  const password = login.password;
  // With DPoP required a browser signs in only when its tokens are cookies.
  at("by-password").hidden = !password || (password.dpop === "required" && !password.cookie);
  at("code-row").hidden = !(password && password.code);
  at("by-oidc").hidden = !login.oidc;
  at("by-dpop").hidden = !spec.components.securitySchemes.dpop;
};
const useToken = () => {
  const given = at("token").value.trim();
  if (!given) return;
  token = given;
  refresh = null;
  forget();
  signedAs("token", "A token is set.");
  at("signin").close();
};
const signIn = async () => {
  const body = { username: at("username").value, password: at("password").value };
  if (at("code").value) body.code = at("code").value;
  forget();
  token = null;
  const answer = await asJson("auth/login", body);
  if (!answer.ok) {
    at("said").textContent = await refusal(answer);
    return;
  }
  const got = await answer.json();
  if (got.token_type === "DPoP") {
    at("said").textContent = "The app gave a token bound to a key. This page cannot use it.";
    return;
  }
  token = got.access_token || null;
  refresh = got.refresh_token || null;
  // Without a token in the answer the browser keeps it as a cookie.
  signedAs(token ? "password" : "cookie", "Signed in as " + body.username + ".");
  at("signin").close();
};
const signOut = async () => {
  try {
    if (signed === "cookie") await asJson("auth/web/logout", {});
    if (signed === "password" && refresh) await asJson("auth/logout", { refresh_token: refresh });
  } finally {
    token = null;
    refresh = null;
    signedAs(null);
  }
};
const failed = (error) => {
  at("said").textContent = "Not sent: " + error.message;
};
const submits = (id, run) => at(id).addEventListener("submit", (event) => {
  event.preventDefault();
  Promise.resolve(run()).catch(failed);
});
submits("by-token", useToken);
submits("by-password", signIn);
at("authorize").addEventListener("click", authorize);
at("close").addEventListener("click", () => at("signin").close());
at("signin").addEventListener("close", forget);
at("signout").addEventListener("click", () => signOut().catch(() => {}));
at("oidc-out").addEventListener("click", () => asJson("auth/oidc/logout", {}).then(() => signedAs(null)).catch(failed));
