//! The security schemes of the app, from `engine.auth/1`: which ways there are
//! to sign in, and what each operation takes.

use serde_json::{Map, Value, json};

/// The ways in of the app. Each one alone is enough.
pub(crate) struct Auth {
    /// Name and scheme of `components.securitySchemes`, in the order of use.
    schemes: Vec<(String, Value)>,
    /// `x-login` of the document: how the page `/docs` can sign in.
    pub(crate) login: Value,
}

fn text<'a>(section: &'a Value, key: &str, or: &'a str) -> &'a str {
    section[key].as_str().unwrap_or(or)
}

fn bearer(about: &str) -> Value {
    json!({"type": "http", "scheme": "bearer", "description": about})
}

impl Auth {
    /// `facts` is the JSON of `engine.auth/1`. Without an `[auth]` module the
    /// app takes a bearer token, as the tokens of dev and tests.
    pub(crate) fn read(facts: &Value) -> Self {
        let mut auth = Self { schemes: Vec::new(), login: json!({}) };
        let cookie = facts["cookie"].as_str();
        let (mut cookies, mut proofs, mut providers) = (false, false, 0);
        for module in facts["modules"].as_array().into_iter().flatten() {
            let sections = module["sections"].as_array().map_or(&[][..], Vec::as_slice);
            match module["name"].as_str() {
                Some("login") => {
                    let none = Value::Null;
                    let settings = sections.first().unwrap_or(&none);
                    let dpop = text(settings, "dpop", "off");
                    let in_cookie = settings["cookie"] == true;
                    cookies |= in_cookie;
                    proofs |= dpop != "off";
                    if dpop != "required" {
                        auth.add("bearer", bearer("The access token of `POST /auth/login`."));
                    }
                    if settings["api_keys"] == true {
                        auth.add("apiKey", bearer("An API key of `POST /auth/keys`, as `Authorization: Bearer vk_...`."));
                    }
                    auth.login["password"] = json!({"cookie": in_cookie, "dpop": dpop, "code": settings["totp"] == true});
                }
                Some("oidc") => {
                    let mut links = Vec::new();
                    for settings in sections {
                        let Some(issuer) = settings["issuer"].as_str() else { continue };
                        // Without an audience the tokens of the provider are no way in: only its login is.
                        let api = match &settings["audience"] {
                            Value::String(one) => !one.is_empty(),
                            Value::Array(all) => !all.is_empty(),
                            _ => false,
                        };
                        let dpop = text(settings, "dpop", "off");
                        proofs |= api && dpop != "off";
                        if api && dpop != "required" {
                            providers += 1;
                            let name = if providers == 1 { "oidc".to_owned() } else { format!("oidc_{providers}") };
                            let url = format!("{}/.well-known/openid-configuration", issuer.trim_end_matches('/'));
                            auth.add(&name, json!({"type": "openIdConnect", "openIdConnectUrl": url}));
                        }
                        if settings["client_id"].is_string() {
                            cookies = true;
                            links.push(Value::from(text(settings, "entry", "")));
                        }
                    }
                    if !links.is_empty() {
                        auth.login["oidc"] = links.into();
                    }
                }
                _ => auth.add("bearer", bearer("A token of this app.")),
            }
        }
        if proofs {
            auth.add("dpop", json!({"type": "http", "scheme": "dpop", "description":
                "A token bound to a key of the client (RFC 9449): `Authorization: DPoP <token>` and a signed proof \
                 in the header `DPoP` of every request."}));
        }
        if cookies && let Some(name) = cookie {
            auth.add("cookie", json!({"type": "apiKey", "in": "cookie", "name": name, "description":
                "Set by signing in from a browser. A write also needs a listed `Origin`."}));
        }
        if auth.schemes.is_empty() {
            auth.add("bearer", json!({"type": "http", "scheme": "bearer"}));
        }
        auth
    }

    fn add(&mut self, name: &str, scheme: Value) {
        if !self.schemes.iter().any(|(known, _)| known == name) {
            self.schemes.push((name.to_owned(), scheme));
        }
    }

    pub(crate) fn schemes(&self) -> Map<String, Value> {
        self.schemes.iter().cloned().collect()
    }

    /// `security` of an operation that needs a caller: any one of the ways, each
    /// with the permission, if the route names one.
    pub(crate) fn needs(&self, permission: Option<&str>) -> Value {
        let roles: Vec<&str> = permission.into_iter().collect();
        self.schemes.iter().map(|(name, _)| json!({name: roles})).collect()
    }
}
