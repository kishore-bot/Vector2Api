//! Before the clock starts: wait for the server, log in and learn the seeded rows.

use std::time::Duration;

use http::Method;
use serde_json::{Value, json};

use crate::app::{self, Kind, Manifest};
use crate::client::Call;
use crate::wire::{Connection, Protocol, Result, Target};

/// How long a start of the server may take.
const START: Duration = Duration::from_secs(180);

async fn connect(target: &Target) -> Result<Connection> {
    let began = std::time::Instant::now();
    loop {
        match Connection::open(target, Protocol::Http2).await {
            Ok(connection) => return Ok(connection),
            Err(error) if began.elapsed() > START => return Err(error),
            Err(_) => tokio::time::sleep(Duration::from_millis(200)).await,
        }
    }
}

/// One request that must give 200.
async fn ask(connection: &mut Connection, send: &Call<'_>) -> Result<Value> {
    let mut request = http::Request::builder().method(send.method.clone()).uri(&send.path);
    if !send.token.is_empty() {
        request = request.header("authorization", format!("Bearer {}", send.token));
    }
    if !send.content_type.is_empty() {
        request = request.header("content-type", send.content_type);
    }
    connection.ready().await;
    let answer = connection.send(request.body(send.body.clone())?).await?;
    if answer.status() != 200 {
        let body = String::from_utf8_lossy(answer.body());
        return Err(format!("{} {}: {} {body}", send.method, send.path, answer.status()).into());
    }
    Ok(serde_json::from_slice(answer.body())?)
}

async fn login(connection: &mut Connection, app: &Manifest, username: &str) -> Result<String> {
    let body = json!({"username": username, "password": app.password});
    let send = Call::json(Method::POST, "/auth/login".into(), "", &body);
    let found = ask(connection, &send).await?;
    Ok(found["access_token"].as_str().ok_or("a login gave no access_token")?.to_owned())
}

type Tokens = Vec<(String, String)>;
type Seeded = Vec<Vec<Vec<(u64, u64)>>>;

pub async fn prepare(target: &Target, app: &Manifest) -> Result<(Tokens, Seeded)> {
    let mut connection = connect(target).await?;
    let mut tokens = Vec::new();
    for tenant in 0..app.tenants {
        let clerk = login(&mut connection, app, &format!("clerk-t{tenant}")).await?;
        let viewer = login(&mut connection, app, &format!("viewer-t{tenant}")).await?;
        tokens.push((clerk, viewer));
    }
    let mut seeded = Vec::new();
    for (tenant, (token, _)) in tokens.iter().enumerate() {
        let mut features = Vec::new();
        for feature in &app.features {
            let mut rows = Vec::new();
            if feature.kind != Kind::Tool {
                let send = Call::get(format!("/{}?size=100", feature.name), token);
                let page = ask(&mut connection, &send).await?;
                for one in page["items"].as_array().ok_or("a page has no items")? {
                    app::row(tenant, one)?;
                    let title = one["title"].as_str().unwrap_or_default();
                    let n = app::number(tenant, title).ok_or("a seeded title has no number")?;
                    rows.push((one["id"].as_u64().ok_or("a row has no id")?, n));
                }
                if rows.len() != 100 {
                    return Err(format!("{}: {} seeded rows instead of 100", feature.name, rows.len()).into());
                }
            }
            features.push(rows);
        }
        seeded.push(features);
    }
    Ok((tokens, seeded))
}
