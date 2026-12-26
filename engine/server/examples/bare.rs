//! The engine without Python: `cargo run --example bare -- FOLDER`, where
//! FOLDER has a `vector.toml` (or none).

use std::error::Error;
use std::path::PathBuf;
use std::sync::Arc;

use http::Method;
use v2_config::{Config, LimitSettings};
use v2_core::Response;
use v2_router::Param;
use v2_runtime::{App, Reply, Route};
use v2_schema::json::{write_data, write_value};
use v2_schema::{Field, Type, Value};
use v2_server::{Host, Signals, Site, limits};

const TEXT: Type = Type::Text {
    min_len: 1,
    max_len: 100,
    rule: None,
};

fn routes() -> Vec<Route> {
    let field = |name: &str, ty| Field {
        name: name.into(),
        ty,
        required: true,
        default: None,
    };
    let order = Type::Object(vec![
        field("item", TEXT),
        field("amount", Type::Int { min: 1, max: 100 }),
    ]);
    let shape = order.clone();
    vec![
        Route::fixed(Method::GET, "/health", Vec::new(), "{\"ok\":true}".into()).essential(true),
        Route::new(Method::GET, "/hello/{name}", |call, _| {
            let mut json = b"{\"hello\":".to_vec();
            write_value(&mut json, call.path.first().unwrap_or(&Value::Null));
            json.push(b'}');
            Reply::Now(Response::json(json))
        })
        .path_params(vec![Param::new("name", TEXT)]),
        Route::new(Method::POST, "/orders", move |call, _| {
            let mut json = Vec::new();
            if let Some(data) = &call.data {
                write_data(&mut json, &shape, data);
            }
            Reply::Now(Response::json(json))
        })
        .json_body(Some(order)),
    ]
}

fn main() -> Result<(), Box<dyn Error>> {
    let folder = std::env::args_os().nth(1).map_or(".".into(), PathBuf::from);
    let mut config = Config::open(&folder, "dev", false)?;
    config.app()?;
    let server = config.server()?;
    let settings = config.limits(LimitSettings::default())?;
    config.refuse_unused()?;
    let app = Arc::new(App::new(routes())?);
    let site = Site::new(&config, &server, limits(&settings), app)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let mut signals = Signals::listen()?;
        let host = Host::start(site).await?;
        println!("listening on https://{}", host.addr());
        host.run(async || signals.next().await).await?;
        Ok(())
    })
}
