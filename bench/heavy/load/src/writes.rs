//! The writes (20 of 100 requests) and the bodies of 100 kB.

use std::sync::atomic::Ordering;

use bytes::Bytes;
use http::Method;
use serde_json::{Value, json};
use tokio::time::Instant;

use crate::app::{self, Kind};
use crate::client::{Call, Client, Owned};
use crate::stats::Outcome;

/// About 100 kB of JSON.
const SHEET_ROWS: u64 = 1400;
const BLOB: usize = 3000;

/// A sheet and the total that must come back.
pub fn sheet(tenant: usize) -> (Bytes, u64) {
    let mut total = 0;
    let rows: Vec<Value> = (0..SHEET_ROWS)
        .map(|n| {
            let (quantity, price) = (n % 20 + 1, 100 + (n + tenant as u64) % 997);
            total += quantity * price;
            json!({"sku": format!("t{tenant}-{n:06}"), "name": "spare part", "quantity": quantity, "price": price})
        })
        .collect();
    (Bytes::from(json!({"rows": rows}).to_string()), total)
}

pub fn priced(tenant: usize, total: u64, body: &[u8]) -> std::result::Result<(), String> {
    let found: Value = serde_json::from_slice(body).map_err(|e| format!("not JSON: {e}"))?;
    let rows = found["rows"].as_array().ok_or("no rows")?;
    let prefix = format!("t{tenant}-");
    let own = rows.iter().all(|r| r["sku"].as_str().is_some_and(|s| s.starts_with(&prefix)));
    match own && rows.len() as u64 == SHEET_ROWS && found["total"].as_u64() == Some(total) {
        true => Ok(()),
        false => Err(format!("{} rows with total {}", rows.len(), found["total"])),
    }
}

fn row_body(tenant: usize, n: u64) -> Value {
    json!({"title": app::title(tenant, 'w', n), "amount": app::amount(tenant, n),
        "bucket": app::bucket(tenant, n)})
}

fn same_title(tenant: usize, body: &[u8], title: &str) -> std::result::Result<(), String> {
    let found: Value = serde_json::from_slice(body).map_err(|e| format!("not JSON: {e}"))?;
    app::row(tenant, &found)?;
    match found["title"] == title {
        true => Ok(()),
        false => Err(format!("wrote {title}, got {}", found["title"])),
    }
}

fn id_of(body: &[u8]) -> Option<u64> {
    // A 201 passed `same_title`, so the row is there to read.
    serde_json::from_slice::<Value>(body).ok()?["id"].as_u64()
}

impl Client {
    pub async fn write(&mut self, planned: Instant) {
        let feature = self.draw(self.shared.app.features.len() as u64) as usize;
        if self.shared.app.features[feature].kind == Kind::Tool {
            return self.upload(feature, planned).await;
        }
        let relation = self.shared.app.features[feature].kind == Kind::Relation;
        let mine: Vec<usize> = (0..self.owned.len()).filter(|&at| self.owned[at].feature == feature).collect();
        let choice = self.draw(100);
        if mine.is_empty() || choice < 45 {
            return self.add(feature, relation, planned).await;
        }
        let at = mine[self.draw(mine.len() as u64) as usize];
        if relation && choice >= 75 {
            return self.add_line(at, planned).await;
        }
        self.change(at, relation, planned).await;
    }

    async fn add(&mut self, feature: usize, relation: bool, planned: Instant) {
        let (tenant, token, n) = (self.tenant, self.clerk(), self.shared.number());
        let name = self.shared.app.features[feature].name.clone();
        let title = app::title(tenant, 'w', n);
        let body = match relation {
            true => json!({"title": title, "amount": app::amount(tenant, n), "lines": [
                {"label": format!("{title}/L0"), "qty": 1}, {"label": format!("{title}/L1"), "qty": 2}]}),
            false => row_body(tenant, n),
        };
        let send = Call::json(Method::POST, format!("/{name}"), &token, &body);
        let route = if relation { "relation add" } else { "plain add" };
        let (outcome, answer) =
            self.ask(route, &send, 201, planned, |body| same_title(tenant, body, &title)).await;
        match outcome {
            Outcome::Ok => {
                if let Some(id) = answer.and_then(|a| id_of(&a.body)) {
                    self.shared.confirmed(feature, id);
                    self.own(Owned { feature, id, titles: vec![title] });
                }
            }
            // The commit may or may not have happened.
            _ => {
                self.shared.unknown[feature].fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    async fn change(&mut self, at: usize, relation: bool, planned: Instant) {
        let (tenant, token, n) = (self.tenant, self.clerk(), self.shared.number());
        let row = self.owned[at].clone();
        let name = self.shared.app.features[row.feature].name.clone();
        let title = app::title(tenant, 'w', n);
        let mut body = row_body(tenant, n);
        if relation {
            body = json!({"title": title, "amount": app::amount(tenant, n)});
        }
        let send = Call::json(Method::PUT, format!("/{name}/{}", row.id), &token, &body);
        let (outcome, _) =
            self.ask("change", &send, 200, planned, |body| same_title(tenant, body, &title)).await;
        match outcome {
            Outcome::Ok => self.owned[at].titles = vec![title],
            _ => self.owned[at].titles.push(title),
        }
    }

    async fn add_line(&mut self, at: usize, planned: Instant) {
        let (tenant, token, n) = (self.tenant, self.clerk(), self.shared.number());
        let row = self.owned[at].clone();
        let name = self.shared.app.features[row.feature].name.clone();
        let label = app::title(tenant, 'w', n);
        let body = json!({"label": label, "qty": 3});
        let send = Call::json(Method::POST, format!("/{name}/{}/lines", row.id), &token, &body);
        self.ask("add line", &send, 200, planned, |body| {
            match serde_json::from_slice::<Value>(body).is_ok_and(|v| v["label"] == label.as_str()) {
                true => Ok(()),
                false => Err("another line came back".into()),
            }
        })
        .await;
    }

    /// A form with a small file.
    async fn upload(&mut self, feature: usize, planned: Instant) {
        let (tenant, token, n) = (self.tenant, self.clerk(), self.shared.number());
        let name = self.shared.app.features[feature].name.clone();
        let label = format!("t{tenant}/u{n}");
        let byte = b'a' + (n % 26) as u8;
        let boundary = "v2heavyboundary";
        let mut body = format!(
            "--{boundary}\r\ncontent-disposition: form-data; name=\"label\"\r\n\r\n{label}\r\n\
             --{boundary}\r\ncontent-disposition: form-data; name=\"blob\"; filename=\"b.bin\"\r\n\
             content-type: application/octet-stream\r\n\r\n"
        )
        .into_bytes();
        body.extend(std::iter::repeat_n(byte, BLOB));
        body.extend(format!("\r\n--{boundary}--\r\n").into_bytes());
        let kind = format!("multipart/form-data; boundary={boundary}");
        let mut send = Call::get(format!("/{name}/upload"), &token);
        send.method = Method::POST;
        send.content_type = &kind;
        send.body = Bytes::from(body);
        let total = u64::from(byte) * BLOB as u64;
        self.ask("upload form", &send, 202, planned, |body| {
            let found: Value = serde_json::from_slice(body).map_err(|e| format!("not JSON: {e}"))?;
            match found["label"] == label.as_str() && found["size"] == BLOB && found["total"] == total {
                true => Ok(()),
                false => Err(format!("sent {label}, got {found}")),
            }
        })
        .await;
    }

    /// A body of 100 kB in, the priced rows out.
    pub async fn big(&mut self, planned: Instant) {
        let (tenant, token) = (self.tenant, self.clerk());
        let tools = self.shared.app.of(Kind::Tool);
        let at = self.draw(tools.len() as u64) as usize;
        let name = self.shared.app.features[tools[at]].name.clone();
        let (body, total) = sheet(tenant);
        let mut send = Call::get(format!("/{name}/sheet"), &token);
        send.method = Method::POST;
        send.content_type = "application/json";
        send.body = body;
        self.ask("body of 100 kB", &send, 200, planned, |body| priced(tenant, total, body)).await;
    }
}
