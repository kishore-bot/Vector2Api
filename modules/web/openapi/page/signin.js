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
// The routes of sign-in take no token in the head: a login stands on its own.
const post = (path, body) => fetch(path, { method: "POST", credentials: "same-origin",
  headers: body ? { "content-type": "application/json" } : {}, body: body && JSON.stringify(body) });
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
  for (const name of login.oidc || []) {
    const link = add(add(at("by-oidc"), "p"), "a", "Sign in with " + (name || "the provider"));
    link.href = "auth/oidc/login" + (name ? "?provider=" + encodeURIComponent(name) : "");
  }
  at("by-cookie").hidden = !((password && password.cookie) || login.oidc);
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
  const answer = await post("auth/login", body);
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
const forgotten = () => {
  token = null;
  refresh = null;
  signedAs(null);
};
// Ends every cookie session of this browser. A refusal keeps the state as it is.
const leave = async () => {
  const login = spec["x-login"] || {};
  const asked = [];
  if (login.password && login.password.cookie) asked.push(post("auth/web/logout", {}));
  if (login.oidc) asked.push(post("auth/oidc/logout"));
  const refused = (await Promise.all(asked)).filter((answer) => !answer.ok);
  if (refused.length) throw new Error(await refusal(refused[0]));
  forgotten();
};
const signOut = async () => {
  if (signed === "cookie") return leave();
  if (signed === "password" && refresh) {
    const answer = await post("auth/logout", { refresh_token: refresh });
    forgotten();
    if (!answer.ok) throw new Error("The session was not ended. " + await refusal(answer));
  } else forgotten();
};
const failed = (error) => {
  authorize();
  at("said").textContent = error.message;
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
at("signout").addEventListener("click", () => signOut().catch(failed));
at("leave").addEventListener("click", () => leave().then(() => at("signin").close()).catch(failed));
