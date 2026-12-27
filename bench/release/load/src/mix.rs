//! The requests of the training: what a heavy app does.

use bytes::Bytes;
use http::{Method, Request, Response, StatusCode, header};
use serde_json::{Value, json};

use crate::wire::Result;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Scenario {
    One,
    List,
    Mine,
    Create,
    Change,
    Stats,
    Sheet,
    Export,
    Invalid,
    Draft,
}

pub const ALL: [Scenario; 10] = [
    Scenario::One,
    Scenario::List,
    Scenario::Mine,
    Scenario::Create,
    Scenario::Change,
    Scenario::Stats,
    Scenario::Sheet,
    Scenario::Export,
    Scenario::Invalid,
    Scenario::Draft,
];

/// Rows of the large JSON body: about 100 kB in and about 100 kB out.
pub const SHEET_ROWS: usize = 1100;
/// Items that one streamed answer gives.
pub const EXPORT_ROWS: usize = 200;

pub fn order(n: u64) -> Value {
    json!({"customer": format!("customer-{}", n % 50), "total": 100 + n % 9000,
        "priority": n % 4 + 1, "note": "Deliver to the back door and ring twice, please."})
}

pub fn sheet() -> Bytes {
    let rows: Vec<Value> = (0..SHEET_ROWS)
        .map(|n| {
            json!({"sku": format!("SKU-{n:06}"), "name": format!("Spare part number {n}"),
                "quantity": n % 20 + 1, "price": 100 + n % 997})
        })
        .collect();
    Bytes::from(json!({"rows": rows}).to_string())
}

/// The rows that the requests may point at.
#[derive(Clone)]
pub struct Data {
    pub token: String,
    pub orders: Vec<u64>,
    pub sheet: Bytes,
}

pub fn request(method: Method, path: &str, token: &str, body: Option<Bytes>) -> Result<Request<Bytes>> {
    let mut request = Request::builder().method(method).uri(path);
    if !token.is_empty() {
        request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    if body.is_some() {
        request = request.header(header::CONTENT_TYPE, "application/json");
    }
    Ok(request.body(body.unwrap_or_default())?)
}

/// What an answer must be: the status, and a text that stands in it.
pub struct Want {
    pub status: StatusCode,
    pub text: &'static str,
}

impl Want {
    pub fn check_status(&self, status: StatusCode) -> Result<()> {
        if status == self.status {
            return Ok(());
        }
        Err(format!("status {status} instead of {}", self.status).into())
    }

    pub fn check(&self, answer: &Response<Bytes>) -> Result<()> {
        let body = answer.body();
        // A compressed body cannot be searched; its status and size still count.
        let found = if answer.headers().contains_key(header::CONTENT_ENCODING) {
            !body.is_empty()
        } else {
            body.windows(self.text.len()).any(|part| part == self.text.as_bytes())
        };
        let start = String::from_utf8_lossy(&body[..body.len().min(200)]);
        self.check_status(answer.status()).map_err(|e| format!("{e}: {start}"))?;
        if !found {
            return Err(format!("the answer has no {}: {start}", self.text).into());
        }
        Ok(())
    }
}

/// The request number `n` of a scenario.
pub fn step(scenario: Scenario, n: u64, data: &Data) -> Result<(Request<Bytes>, Want)> {
    let token = data.token.as_str();
    let id = data.orders[(n as usize).wrapping_mul(31) % data.orders.len()];
    let text = |value: Value| Some(Bytes::from(value.to_string()));
    let (mut request, status, find) = match scenario {
        Scenario::One => (request(Method::GET, &format!("/orders/{id}"), token, None)?, 200, "customer"),
        Scenario::List => (request(Method::GET, "/orders/?size=50", token, None)?, 200, "items"),
        Scenario::Mine => (request(Method::GET, "/orders/mine?size=20", token, None)?, 200, "items"),
        Scenario::Create => (request(Method::POST, "/orders/", token, text(order(n)))?, 201, "id"),
        Scenario::Change => (
            request(Method::PUT, &format!("/orders/{id}"), token, text(order(n)))?,
            200,
            "customer",
        ),
        Scenario::Stats => (request(Method::GET, "/orders/stats", token, None)?, 200, "highest"),
        Scenario::Sheet => (
            request(Method::POST, "/orders/sheet", token, Some(data.sheet.clone()))?,
            200,
            "amount",
        ),
        Scenario::Export => (
            request(Method::GET, &format!("/orders/export?rows={EXPORT_ROWS}"), token, None)?,
            200,
            "customer",
        ),
        Scenario::Invalid => (
            request(Method::POST, "/orders/", token, text(json!({"customer": "", "total": -1,
                "priority": 9, "note": "x"})))?,
            422,
            "E_VALIDATION",
        ),
        Scenario::Draft => {
            if n.is_multiple_of(5) {
                let body = text(json!({"title": format!("Draft {n}"), "text": "Call back next week."}));
                (request(Method::POST, "/drafts/", token, body)?, 201, "id")
            } else {
                (request(Method::GET, "/drafts/?size=20", token, None)?, 200, "items")
            }
        }
    };
    // Every second large read asks for a compressed answer.
    if matches!(scenario, Scenario::List | Scenario::Sheet) && n.is_multiple_of(2) {
        request.headers_mut().insert(header::ACCEPT_ENCODING, "gzip".parse()?);
    }
    Ok((request, Want { status: StatusCode::from_u16(status)?, text: find }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data() -> Data {
        Data { token: "t".into(), orders: vec![1, 2, 3], sheet: sheet() }
    }

    #[test]
    fn sheet_is_about_100_kb() {
        let size = sheet().len();
        assert!((80_000..130_000).contains(&size), "{size}");
    }

    #[test]
    fn every_scenario_builds_a_signed_request() {
        for scenario in ALL {
            for n in [0, 1, 7] {
                let (request, _) = step(scenario, n, &data()).unwrap();
                assert_eq!(request.headers()[header::AUTHORIZATION], "Bearer t", "{scenario:?}");
            }
        }
    }

    #[test]
    fn a_wrong_status_or_text_is_an_error() {
        let want = Want { status: StatusCode::OK, text: "items" };
        let answer = |status: u16, body: &'static str| {
            Response::builder().status(status).body(Bytes::from_static(body.as_bytes())).unwrap()
        };
        assert!(want.check(&answer(200, "{\"items\":[]}")).is_ok());
        assert!(want.check(&answer(200, "{}")).is_err());
        assert!(want.check(&answer(500, "items")).is_err());
    }
}
