//! `geo.ogc/1`: OGC API Features, part 1, read only, under `[geo] ogc`. The
//! arguments are `[method, path, query, headers, asker, body, [entry, rest]]`
//! and the answer `[status, headers, body]`. A caller of a tenant is needed; a
//! collection with `allow` needs that permission. The tenant of every row read
//! is the one of the caller.

mod features;
mod pages;
mod query;
mod route;

use serde_json::{Value, json};
use v2_db_use::Param;
use v2_sdk::{Args, Call, Error, Reply, Val, Work};

use crate::asker::{Asker, asker};
use crate::core::{Core, Shared};
use crate::layer::KeyType;
use crate::sql::Bounds;
use crate::words::text_key;
use pages::{GEOJSON, JSON, OPENAPI};
use route::{Asked, Refusal, Want};

fn reply(status: i64, media: &str, body: &Value) -> Reply {
    let header = |name: &str, value: &str| Val::list([Val::from(name), Val::from(value)]);
    // The rows of one tenant: no shared cache may keep them.
    let headers = Val::list([header("content-type", media), header("cache-control", "private, no-store")]);
    Reply::Value(Val::list([Val::Int(status), headers, Val::Bytes(body.to_string().into_bytes())]))
}

fn refused((status, code, description): Refusal) -> Reply {
    reply(status, JSON, &json!({ "code": code, "description": description }))
}

async fn answer(core: &Core, asker: &Asker, asked: Asked) -> Result<Reply, Error> {
    let config = &core.config;
    let base = config.ogc.as_deref().unwrap_or_default();
    let readable = || config.layers.iter().filter(|layer| layer.publish && asker.may(layer.allow.as_deref()));
    Ok(match asked.want {
        Want::Landing => reply(200, JSON, &pages::landing(config, base)),
        Want::Conformance => reply(200, JSON, &pages::conformance()),
        Want::Api => reply(200, OPENAPI, &pages::api(config, readable(), base)),
        Want::Collections => reply(200, JSON, &pages::collections(readable(), base)),
        Want::Collection(at) => reply(200, JSON, &pages::collection(&config.layers[at], base)),
        Want::Items(at, page) => {
            let layer = &config.layers[at];
            let [all, one, across] = core.funs[at].items.ok_or_else(|| Error::failed("geo", "the layer is not published"))?;
            let fun = match page.bounds {
                Bounds::All => all,
                Bounds::One => one,
                Bounds::Across => across,
            };
            let after = page.after.map_or(Param::NONE, |key| text_key(layer, key));
            // One more than the page, to know whether there is a next one.
            let mut values: Vec<Param> = vec![after, (page.limit + 1).into()];
            if layer.time.is_some() {
                values.extend(page.ends.map(Param::from));
            }
            values.extend(page.sides.into_iter().map(Param::from));
            let found = core.run(fun, None, &asker.tenant, &values).await?;
            let rows = found.rows().iter().map(|row| features::feature(layer, row)).collect::<Result<_, _>>()?;
            let own = format!("{base}/collections/{}/items", layer.name);
            let query = asked.params;
            let this = format!("{own}{}", query.again(None));
            let size = usize::try_from(page.limit).unwrap_or(0);
            let made = features::page(rows, size, this, |after| format!("{own}{}", query.again(Some(after))));
            reply(200, GEOJSON, &made)
        }
        Want::Item(at, key) => {
            let layer = &config.layers[at];
            let values = [text_key(layer, key.clone())];
            let found = core.run(core.funs[at].get, None, &asker.tenant, &values).await?;
            // A row of another tenant is not there, as a row that never was.
            let Some(row) = found.rows().first() else {
                return Ok(refused((404, "NotFound", "there is nothing here".into())));
            };
            let collection = format!("{base}/collections/{}", layer.name);
            // A number and a UUID hold nothing that a path cannot.
            let in_path = match layer.key_type {
                KeyType::Text => percent_encoding::utf8_percent_encode(&key, percent_encoding::NON_ALPHANUMERIC).to_string(),
                _ => key,
            };
            let own = format!("{collection}/items/{in_path}");
            reply(200, GEOJSON, &features::single(features::feature(layer, row)?, own, collection))
        }
    })
}

fn read(core: &Core, args: &Args<'_>) -> Result<Result<(Asker, Asked), Refusal>, Error> {
    let asker = match asker(args, 4) {
        Ok(asker) => asker,
        Err(error) => return Ok(Err((403, "Forbidden", error.message().to_owned()))),
    };
    let rest = if args.is_null(6) { "" } else { args.list(6)?.text(1)? };
    Ok(route::read(&core.config, &asker, rest, args.text(2)?).map(|asked| (asker, asked)))
}

pub(crate) fn http(call: Call<Shared>) -> Work {
    let core = call.instance().clone();
    let asked = call.args().and_then(|args| read(&core, &args));
    Box::pin(async move {
        match asked? {
            Err(refusal) => Ok(refused(refusal)),
            Ok((asker, asked)) => match answer(&core, &asker, asked).await {
                Ok(reply) => Ok(reply),
                Err(error) => Ok(refused(match error.code() {
                    "E_UNAVAILABLE" => (503, "Unavailable", error.message().to_owned()),
                    "E_VALIDATION" => (400, "InvalidParameterValue", error.message().to_owned()),
                    _ => (500, "ServerError", "the maps could not be read".into()),
                })),
            },
        }
    })
}
