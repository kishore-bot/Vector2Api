//! The entry of decoding: the catalog and the plans of `db.load/1`, from cells.
//! Only this file and the decoders depend on the ABI shapes.

use v2_sdk::Val;

use crate::cells::list;
use crate::decode_model::{catalog, silent_about_tenant};
use crate::decode_step::plan;
use crate::error::{Error, Res};
use crate::model::Catalog;
use crate::plan::Plan;

/// A table of a module says on purpose when it has no tenant.
///
/// # Errors
/// A model leaves the tenant cell empty.
pub fn tenant_said(catalog_raw: &Val) -> Res<()> {
    match silent_about_tenant(catalog_raw)?.first() {
        None => Ok(()),
        Some(name) => Err(Error::new(
            format!("model \"{name}\""),
            "a module table names its tenant field, or says \"none\" when its rows belong to no tenant",
        )),
    }
}

/// Reads the catalog and the list of plans. Nothing is checked here yet.
pub fn load(catalog_raw: &Val, plans_raw: &Val) -> Res<(Catalog, Vec<Plan>)> {
    let catalog = catalog(catalog_raw)?;
    let plans = list(plans_raw, "decode_load")?
        .iter()
        .map(plan)
        .collect::<Res<Vec<_>>>()?;
    Ok((catalog, plans))
}
