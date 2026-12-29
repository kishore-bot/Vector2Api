//! The reads: 70 of 100 requests, and the lists of 100 rows.

use serde_json::{Value, json};
use tokio::time::Instant;

use crate::app::{self, Kind};
use crate::client::{Call, Client};

type Checked = std::result::Result<(), String>;

fn parsed(body: &[u8]) -> std::result::Result<Value, String> {
    serde_json::from_slice(body).map_err(|e| format!("not JSON: {e}"))
}

fn rows(tenant: usize, list: &Value) -> Checked {
    list.as_array().ok_or("no list of rows")?.iter().try_for_each(|one| app::row(tenant, one))
}

/// A value of a query string.
fn encoded(text: &str) -> String {
    text.bytes()
        .map(|b| match b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            true => char::from(b).to_string(),
            false => format!("%{b:02X}"),
        })
        .collect()
}

/// One JSON value on each line, as a stream sends them.
fn lines(body: &[u8]) -> std::result::Result<Vec<Value>, String> {
    body.split(|&b| b == b'\n').filter(|line| !line.is_empty()).map(parsed).collect()
}

/// Every line under a row carries the tenant of the row.
fn full(tenant: usize, body: &[u8], id: u64, seeded: bool) -> Checked {
    let row = parsed(body)?;
    if row["id"].as_u64() != Some(id) {
        return Err(format!("asked for {id}, got {}", row["id"]));
    }
    app::row(tenant, &row)?;
    let title = row["title"].as_str().unwrap_or_default();
    // A changed row keeps its old lines, so only a seeded one is compared with its title.
    let prefix = if seeded { format!("{title}/L") } else { format!("t{tenant}/") };
    let found = row["lines"].as_array().ok_or("no lines")?;
    if found.len() < 2 || !found.iter().all(|l| l["label"].as_str().is_some_and(|t| t.starts_with(&prefix))) {
        return Err(format!("the lines of {title} are {}", row["lines"]));
    }
    Ok(())
}

impl Client {
    /// A seeded row of `tenant` in `feature`, as (id, n).
    fn seeded(&mut self, tenant: usize, feature: usize) -> (u64, u64) {
        let len = self.shared.seeded[tenant][feature].len() as u64;
        let at = self.draw(len) as usize;
        self.shared.seeded[tenant][feature].get(at).copied().unwrap_or((0, 0))
    }

    pub async fn read(&mut self, planned: Instant) {
        let feature = self.draw(self.shared.app.features.len() as u64) as usize;
        match self.shared.app.features[feature].kind {
            Kind::Plain => self.read_plain(feature, planned).await,
            Kind::Relation => self.read_relation(feature, planned).await,
            Kind::Tool => self.read_tool(feature, planned).await,
        }
    }

    async fn read_plain(&mut self, feature: usize, planned: Instant) {
        let (tenant, token, viewer) = (self.tenant, self.clerk(), self.viewer());
        let name = self.shared.app.features[feature].name.clone();
        match self.draw(100) {
            0..40 => {
                let (id, n) = self.seeded(tenant, feature);
                let send = Call::get(format!("/{name}/{id}"), &token);
                self.ask("plain one", &send, 200, planned, |body| {
                    let row = parsed(body)?;
                    app::row(tenant, &row)?;
                    let title = app::title(tenant, 's', n);
                    if row["id"].as_u64() == Some(id) && row["title"] == title.as_str() {
                        Ok(())
                    } else {
                        Err(format!("asked for {id} {title}, got {} {}", row["id"], row["title"]))
                    }
                })
                .await;
            }
            40..65 => self.variant(feature, planned).await,
            65..80 => self.two_pages(&name, planned).await,
            // A row that this client made: a change may still be in another worker's cache.
            80..90 => {
                let own: Vec<u64> = self.owned.iter().filter(|o| o.feature == feature).map(|o| o.id).collect();
                let id = match own.is_empty() {
                    true => self.seeded(tenant, feature).0,
                    false => own[self.draw(own.len() as u64) as usize],
                };
                let send = Call::get(format!("/{name}/{id}"), &token);
                self.ask("plain own", &send, 200, planned, |body| app::row(tenant, &parsed(body)?)).await;
            }
            90..95 => {
                let other = (tenant + 1 + self.draw(self.shared.app.tenants as u64 - 1) as usize)
                    % self.shared.app.tenants;
                let id = self.seeded(other, feature).0;
                let send = Call::get(format!("/{name}/{id}"), &token);
                self.ask("plain row of another tenant", &send, 404, planned, |_| Ok(())).await;
            }
            _ => {
                let body = json!({"title": app::title(tenant, 'w', 1), "amount": 1, "bucket": "x"});
                let send = Call::json(http::Method::POST, format!("/{name}"), &viewer, &body);
                self.ask("viewer writes", &send, 403, planned, |_| Ok(())).await;
            }
        }
    }

    /// A page and the one after it: the cursor goes on where the first one ended.
    async fn two_pages(&mut self, name: &str, planned: Instant) {
        let (tenant, token) = (self.tenant, self.clerk());
        let send = Call::get(format!("/{name}?size=10"), &token);
        let (_, first) =
            self.ask("plain page", &send, 200, planned, |body| rows(tenant, &parsed(body)?["items"])).await;
        let Some(first) = first.and_then(|answer| parsed(&answer.body).ok()) else { return };
        // There are 100 seeded rows and more, so a first page of 10 has a next one.
        let cursor = first["next"].as_str().unwrap_or_default();
        let last = first["items"].as_array().and_then(|l| l.last()).and_then(|r| r["id"].as_u64());
        let send = Call::get(format!("/{name}?size=10&cursor={}", encoded(cursor)), &token);
        self.ask("plain page two", &send, 200, Instant::now(), |body| {
            let found = parsed(body)?;
            rows(tenant, &found["items"])?;
            let ids: Vec<u64> = found["items"].as_array().into_iter().flatten().filter_map(|r| r["id"].as_u64()).collect();
            match ids.len() == 10 && ids.is_sorted() && ids.first().copied() > last {
                true => Ok(()),
                false => Err(format!("after the row {last:?} came {ids:?}")),
            }
        })
        .await;
    }

    /// stats, find with a filter class and a header, or the export stream.
    async fn variant(&mut self, feature: usize, planned: Instant) {
        let (tenant, token) = (self.tenant, self.clerk());
        let name = self.shared.app.features[feature].name.clone();
        match self.shared.app.features[feature].variant.as_str() {
            "stats" => {
                let send = Call::get(format!("/{name}/stats"), &token);
                self.ask("stats", &send, 200, planned, |body| {
                    let found = parsed(body)?;
                    let prefix = format!("t{tenant}/b");
                    let list = found.as_array().filter(|l| !l.is_empty()).ok_or("no buckets")?;
                    match list.iter().all(|b| b["bucket"].as_str().is_some_and(|t| t.starts_with(&prefix))) {
                        true => Ok(()),
                        false => Err(format!("t{tenant} got {found}")),
                    }
                })
                .await;
            }
            "find" => {
                let floor = self.draw(50_000);
                let trace = format!("t{tenant}-{floor}");
                let mut send = Call::get(format!("/{name}/find?floor={floor}&size=10"), &token);
                send.extra = Some(("x-trace", trace.clone()));
                self.ask("find", &send, 200, planned, |body| {
                    let found = parsed(body)?;
                    if found["trace"] != trace.as_str() {
                        return Err(format!("the trace is {}", found["trace"]));
                    }
                    rows(tenant, &found["items"])?;
                    let low = found["items"].as_array().into_iter().flatten();
                    match low.filter(|r| r["amount"].as_u64() < Some(floor)).count() {
                        0 => Ok(()),
                        n => Err(format!("{n} rows under the floor {floor}")),
                    }
                })
                .await;
            }
            _ => {
                let send = Call::get(format!("/{name}/export?rows=20"), &token);
                self.ask("export stream", &send, 200, planned, |body| {
                    let found = lines(body)?;
                    if found.len() != 20 {
                        return Err(format!("{} lines instead of 20", found.len()));
                    }
                    found.iter().try_for_each(|one| app::row(tenant, one))
                })
                .await;
            }
        }
    }

    async fn read_relation(&mut self, feature: usize, planned: Instant) {
        let (tenant, token) = (self.tenant, self.clerk());
        let name = self.shared.app.features[feature].name.clone();
        match self.draw(100) {
            0..70 => {
                let (id, _) = self.seeded(tenant, feature);
                let send = Call::get(format!("/{name}/{id}"), &token);
                self.ask("relation full", &send, 200, planned, |body| full(tenant, body, id, true)).await;
            }
            70..90 => {
                let send = Call::get(format!("/{name}?size=10"), &token);
                self.ask("relation page", &send, 200, planned, |body| rows(tenant, &parsed(body)?["items"])).await;
            }
            _ => {
                let (id, _) = self.seeded((tenant + 1) % self.shared.app.tenants, feature);
                let send = Call::get(format!("/{name}/{id}"), &token);
                self.ask("relation row of another tenant", &send, 404, planned, |_| Ok(())).await;
            }
        }
    }

    async fn read_tool(&mut self, feature: usize, planned: Instant) {
        let (tenant, token) = (self.tenant, self.clerk());
        let name = self.shared.app.features[feature].name.clone();
        let number = self.draw(1000);
        match self.draw(3) {
            0 => {
                let trace = format!("t{tenant}-{number}");
                let mut send = Call::get(format!("/{name}/echo"), &token);
                send.extra = Some(("x-trace", trace.clone()));
                self.ask("echo header", &send, 200, planned, |body| {
                    let found = parsed(body)?;
                    match found["trace"] == trace.as_str() && found["tenant"] == format!("t{tenant}").as_str() {
                        true => Ok(()),
                        false => Err(format!("sent {trace}, got {found}")),
                    }
                })
                .await;
            }
            1 => {
                let send = Call::get(format!("/{name}/file?number={number}"), &token);
                self.ask("file", &send, 200, planned, |body| {
                    match body == format!("t{tenant},{number}\n").repeat(200).as_bytes() {
                        true => Ok(()),
                        false => Err("another file came".into()),
                    }
                })
                .await;
            }
            _ => {
                let send = Call::get(format!("/{name}/feed?rows=20"), &token);
                self.ask("feed stream", &send, 200, planned, |body| {
                    let found = lines(body)?;
                    let own = format!("t{tenant}");
                    let right = found.iter().enumerate()
                        .all(|(n, one)| one["tenant"] == own.as_str() && one["n"].as_u64() == Some(n as u64));
                    match right && found.len() == 20 {
                        true => Ok(()),
                        false => Err(format!("{} lines, or another tenant", found.len())),
                    }
                })
                .await;
            }
        }
    }

    /// A list of 100: the seeded rows alone give that many.
    pub async fn list(&mut self, planned: Instant) {
        let (tenant, token) = (self.tenant, self.clerk());
        let tables: Vec<usize> = (0..self.shared.app.features.len())
            .filter(|&at| self.shared.app.features[at].kind != Kind::Tool)
            .collect();
        let feature = tables[self.draw(tables.len() as u64) as usize];
        let name = self.shared.app.features[feature].name.clone();
        let send = Call::get(format!("/{name}?size=100"), &token);
        self.ask("list of 100", &send, 200, planned, |body| {
            let found = parsed(body)?;
            match found["items"].as_array().map(Vec::len) {
                Some(100) => rows(tenant, &found["items"]),
                other => Err(format!("{other:?} rows instead of 100")),
            }
        })
        .await;
    }
}
