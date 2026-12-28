//! The one JSON object that `engine.call/1` takes, by the names of the
//! handler's parameters.

use serde_json::{Map, Value as Json};
use v2_schema::json::rename_keys;
use v2_sdk::Error;

fn invalid(message: impl Into<String>) -> Error {
    Error::refused("E_VALIDATION", message)
}

fn json(text: &[u8], what: &str) -> Result<Json, Error> {
    serde_json::from_slice(text).map_err(|error| invalid(format!("{what} is not JSON: {error}")))
}

fn written(object: Map<String, Json>) -> Vec<u8> {
    Json::Object(object).to_string().into_bytes()
}

/// The properties and the required names of an input schema, and where each
/// value is read.
pub struct Schema {
    input: Json,
    places: Json,
}

impl Schema {
    /// # Errors
    /// The engine sent no JSON.
    pub fn read(input: &str, places: &str) -> Result<Self, Error> {
        let input = json(input.as_bytes(), "the schema of the route")?;
        let places = json(places.as_bytes(), "the places of the route")?;
        Ok(Self { input, places })
    }

    /// A `@raw` route: its body and headers go as they are.
    #[must_use]
    pub fn raw(&self) -> bool {
        self.places["$raw"] == true
    }

    fn has(&self, name: &str) -> bool {
        self.input["properties"].get(name).is_some()
    }

    fn required(&self) -> impl Iterator<Item = &str> {
        self.input["required"].as_array().into_iter().flatten().filter_map(Json::as_str)
    }

    /// An object, a list or one of several, outside the path, the query, the
    /// headers and the cookies: what only a body holds.
    fn structured(&self, name: &str) -> bool {
        let property = &self.input["properties"][name];
        self.places.get(name).is_none()
            && (matches!(property["type"].as_str(), Some("object" | "array")) || property.get("anyOf").is_some())
    }

    /// The schema of `name` without `| null`.
    fn plain(&self, name: &str) -> &Json {
        let property = &self.input["properties"][name];
        property["anyOf"].as_array().and_then(|all| all.first()).unwrap_or(property)
    }

    fn is_list(&self, name: &str) -> bool {
        self.places.get(name).is_some() && self.plain(name)["type"] == "array"
    }

    /// The parameter that is read from `place` under the name `wire`.
    fn at(&self, place: &str, wire: &str) -> Option<&str> {
        let places = self.places.as_object()?;
        let same = |name: &str| match place {
            "header" => name.eq_ignore_ascii_case(wire),
            _ => name == wire,
        };
        let found = places.iter().find(|(_, one)| one["in"] == place && one["name"].as_str().is_some_and(same));
        found.map(|(parameter, _)| parameter.as_str())
    }

    /// The renames of `json_names` and `Json()`: of what is sent, or `answer`.
    fn renames(&self, of: &str) -> Vec<(Box<str>, Box<str>)> {
        let pairs = self.places["$names"][of].as_array().into_iter().flatten();
        let pair = |one: &Json| Some((one[0].as_str()?.into(), one[1].as_str()?.into()));
        pairs.filter_map(pair).collect()
    }

    /// A value of the test with the keys as they are written outside.
    fn said(&self, value: Json) -> Result<Json, Error> {
        let names = self.renames("sent");
        if names.is_empty() {
            return Ok(value);
        }
        json(&rename_keys(value.to_string().as_bytes(), &names), "a value")
    }

    /// The name outside of a parameter that the test names as Python does.
    fn outside<'a>(&'a self, name: &'a str) -> &'a str {
        if self.has(name) || self.is_filter(name) {
            return name;
        }
        let pairs = self.places["$names"]["sent"].as_array().into_iter().flatten();
        let mut found = pairs.filter(|one| one[0] == name).filter_map(|one| one[1].as_str());
        found.next().unwrap_or(name)
    }

    /// The body of an answer with the Python names, as the method returns it.
    #[must_use]
    pub fn answered(&self, body: &[u8]) -> Vec<u8> {
        let back: Vec<_> = self.renames("answer").into_iter().map(|(name, outside)| (outside, name)).collect();
        rename_keys(body, &back)
    }

    /// Whether `parameter` is a class of filters.
    fn is_filter(&self, parameter: &str) -> bool {
        let places = self.places.as_object();
        places.is_some_and(|places| places.values().any(|one| one["of"] == parameter))
    }
}

/// Puts `value` under `name`, with the names that the route has outside. A
/// filter class is spread into its fields.
fn put(schema: &Schema, object: &mut Map<String, Json>, name: &str, value: Json) -> Result<(), Error> {
    let value = schema.said(value)?;
    if let Json::Object(fields) = &value
        && schema.is_filter(name)
    {
        for (field, value) in fields {
            if !value.is_null() && object.insert(field.clone(), value.clone()).is_some() {
                return Err(invalid(format!("{field} is given twice")));
            }
        }
        return Ok(());
    }
    match object.insert(schema.outside(name).to_owned(), value) {
        None => Ok(()),
        Some(_) => Err(invalid(format!("{name} is given twice"))),
    }
}

/// The input of a call by handler. `names` are the parameters of the method in
/// their order; those that a client does not send, such as the caller, are
/// passed over.
///
/// # Errors
/// There are more values than the route takes, or one is given twice.
pub fn of_handler(schema: &Schema, names: &[String], positional: &[u8], keywords: &[u8]) -> Result<Vec<u8>, Error> {
    let (Json::Array(positional), Json::Object(keywords)) =
        (json(positional, "the arguments")?, json(keywords, "the keywords")?)
    else {
        return Err(invalid("the arguments are a list and the keywords an object"));
    };
    let mut free = names.iter().filter(|name| schema.has(schema.outside(name)) || schema.is_filter(name));
    let mut object = Map::new();
    for value in positional {
        let name = free.next().ok_or_else(|| invalid("more values than the route takes"))?;
        put(schema, &mut object, name, value)?;
    }
    for (name, value) in keywords {
        put(schema, &mut object, &name, value)?;
    }
    Ok(written(object))
}

/// `%41` and `+` of a query.
fn decoded(text: &str) -> String {
    let mut out = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((&first, tail)) = rest.split_first() {
        rest = tail;
        let hex = |pair: &[u8]| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok();
        match first {
            b'+' => out.push(b' '),
            b'%' if let Some(byte) = tail.get(..2).and_then(hex) => {
                out.push(byte);
                rest = &tail[2..];
            }
            other => out.push(other),
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A text of a path, a query or a header, as the value that `kind` takes.
fn value_of(kind: &Json, text: String) -> Json {
    let kind = kind["type"].as_str();
    let parsed = matches!(kind, Some("integer" | "number" | "boolean"))
        .then(|| serde_json::from_str::<Json>(&text).ok())
        .flatten()
        .filter(|value| value.is_number() || value.is_boolean());
    parsed.unwrap_or(Json::String(text))
}

/// Adds one text of the parameter `name`: a list takes it again and again.
fn add(schema: &Schema, object: &mut Map<String, Json>, name: &str, text: String) -> Result<(), Error> {
    let plain = schema.plain(name);
    if schema.is_list(name) {
        let value = value_of(&plain["items"], text);
        if let Json::Array(items) = object.entry(name).or_insert_with(|| Json::Array(Vec::new())) {
            items.push(value);
        }
        return Ok(());
    }
    let value = value_of(plain, text);
    match object.insert(name.to_owned(), value) {
        None => Ok(()),
        Some(_) => Err(invalid(format!("{name} is given twice"))),
    }
}

/// What a test sends besides the path and the body.
#[derive(serde::Deserialize, Default)]
struct Sent {
    headers: Vec<(String, String)>,
    cookies: Vec<(String, String)>,
}

/// The headers that every route gets, also one that does not declare them.
const ALWAYS: [&str; 2] = ["cookie", "origin"];

/// A test says who asks with `caller=`, never with a token.
///
/// # Errors
/// `headers=` has `authorization`, in any letter case.
pub fn refuse_authorization(sent: Option<&[u8]>) -> Result<(), Error> {
    let sent: Sent = sent.and_then(|sent| serde_json::from_slice(sent).ok()).unwrap_or_default();
    match sent.headers.iter().any(|(name, _)| name.eq_ignore_ascii_case("authorization")) {
        true => Err(invalid("headers= takes no authorization. Say who asks with caller=.")),
        false => Ok(()),
    }
}

impl Schema {
    /// The `cookie` and `origin` headers of `sent` that the route does not
    /// declare, in the form of `sent`. None without any.
    ///
    /// # Errors
    /// `sent` holds something else than texts.
    pub fn added(&self, sent: Option<&[u8]>) -> Result<Option<Vec<u8>>, Error> {
        let Some(sent) = sent else { return Ok(None) };
        let sent: Sent = serde_json::from_slice(sent).map_err(|_| invalid("headers and cookies are texts"))?;
        let added: Vec<_> = sent.headers.into_iter().filter(|(name, _)| self.undeclared(name)).collect();
        Ok((!added.is_empty()).then(|| serde_json::json!({"headers": added, "cookies": []}).to_string().into_bytes()))
    }

    fn undeclared(&self, header: &str) -> bool {
        self.at("header", header).is_none() && ALWAYS.iter().any(|one| header.eq_ignore_ascii_case(one))
    }
}

/// The input of a call by path: the path values, the query, the headers and
/// cookies, and the body under the name of the one parameter that can be the body.
///
/// # Errors
/// The query names a value twice, the route does not read a header or a cookie
/// that was given, or it is not certain which parameter is the body.
pub fn of_path(
    schema: &Schema,
    path: Vec<(String, String)>,
    query: &str,
    body: Option<&[u8]>,
    sent: Option<&[u8]>,
) -> Result<Vec<u8>, Error> {
    let mut object = Map::new();
    for (name, text) in path {
        let value = value_of(schema.plain(&name), text);
        object.insert(name, value);
    }
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (name, text) = pair.split_once('=').unwrap_or((pair, ""));
        let (name, text) = (decoded(name), decoded(text));
        add(schema, &mut object, &name, text)?;
    }
    let sent: Sent = match sent {
        Some(sent) => serde_json::from_slice(sent).map_err(|_| invalid("headers and cookies are texts"))?,
        None => Sent::default(),
    };
    for (place, values) in [("header", sent.headers), ("cookie", sent.cookies)] {
        for (wire, text) in values {
            if place == "header" && schema.undeclared(&wire) {
                continue;
            }
            let name = schema.at(place, &wire).ok_or_else(|| {
                invalid(format!("the route reads no {place} named {wire}. Declare it, or leave it out"))
            })?;
            let name = name.to_owned();
            add(schema, &mut object, &name, text)?;
        }
    }
    if let Some(body) = body {
        let body = json(body, "the body")?;
        let mut open = schema.required().filter(|name| !object.contains_key(*name) && schema.structured(name));
        let (Some(name), None) = (open.next(), open.next()) else {
            return Err(invalid(
                "which parameter the body belongs to is not certain for this route. Use client.call",
            ));
        };
        let name = name.to_owned();
        object.insert(name, body);
    }
    Ok(written(object))
}

#[cfg(test)]
mod tests {
    use super::{Schema, of_handler, of_path};

    const SCHEMA: &str = r#"{"properties":{"id":{"type":"integer"},"note":{"type":"string"},"order":{"type":"object"}},"required":["id","order"]}"#;

    #[test]
    fn the_caller_is_passed_over_and_places_follow_the_method() {
        let names = ["caller", "id", "order"].map(String::from);
        let schema = &Schema::read(SCHEMA, "{}").expect("JSON");
        let input = of_handler(schema, &names, br#"[7,{"a":1}]"#, br#"{"note":"x"}"#).expect("valid");
        assert_eq!(input, br#"{"id":7,"note":"x","order":{"a":1}}"#);
        assert!(of_handler(schema, &names, b"[7,{},1]", b"{}").is_err());
        assert!(of_handler(schema, &names, b"[7]", br#"{"id":8}"#).is_err());
    }

    #[test]
    fn a_path_call_puts_each_part_under_its_name() {
        let path = vec![("id".to_owned(), "7".to_owned())];
        let schema = &Schema::read(SCHEMA, "{}").expect("JSON");
        let input = of_path(schema, path, "note=a+b%21", Some(b"{}"), None).expect("valid");
        assert_eq!(input, br#"{"id":7,"note":"a b!","order":{}}"#);
        assert!(of_path(schema, Vec::new(), "note=1&note=2", None, None).is_err());
        assert!(of_path(&Schema::read(r#"{"properties":{}}"#, "{}").expect("JSON"), Vec::new(), "", Some(b"{}"), None).is_err());
    }

    #[test]
    fn lists_headers_and_filters_go_under_their_parameters() {
        let input = r#"{"properties":{"tag":{"type":"array","items":{"type":"integer"}},"shop":{"type":"string"},"state":{"type":"string"}}}"#;
        let places = r#"{"tag":{"in":"query","name":"tag"},"shop":{"in":"header","name":"X-Shop"},"state":{"in":"query","name":"state","of":"filters"}}"#;
        let schema = &Schema::read(input, places).expect("JSON");
        let sent = br#"{"headers":[["x-shop","a"]],"cookies":[]}"#;
        let made = of_path(schema, Vec::new(), "tag=1&tag=2", None, Some(sent)).expect("valid");
        assert_eq!(made, br#"{"shop":"a","tag":[1,2]}"#);
        let sent = br#"{"headers":[["X-Other","a"]],"cookies":[]}"#;
        assert!(of_path(schema, Vec::new(), "", None, Some(sent)).is_err());
        let names = ["filters".to_owned()];
        let made = of_handler(schema, &names, br#"[{"state":"open"}]"#, b"{}").expect("valid");
        assert_eq!(made, br#"{"state":"open"}"#);
    }

    #[test]
    fn python_names_go_out_as_the_route_says_them() {
        let input = r#"{"properties":{"userId":{"type":"integer"},"new":{"type":"object"}},"required":["new"]}"#;
        let places = r#"{"userId":{"in":"query","name":"userId"},"$names":{"sent":[["user_id","userId"],["first_name","firstName"]],"answer":[["first_name","firstName"]]}}"#;
        let schema = &Schema::read(input, places).expect("JSON");
        let names = ["user_id", "new"].map(String::from);
        let made = of_handler(schema, &names, br#"[3,{"first_name":"first_name"}]"#, b"{}").expect("valid");
        assert_eq!(made, br#"{"new":{"firstName":"first_name"},"userId":3}"#);
        assert_eq!(schema.answered(br#"{"firstName":"a"}"#), br#"{"first_name":"a"}"#);
    }
}
