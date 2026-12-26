//! The entry of decoding: the catalog and the plans of `db.load/1`, from cells.
//! Only this file and the decoders depend on the ABI shapes.

use v2_sdk::Val;

use crate::cells::list;
use crate::decode_model::catalog;
use crate::decode_step::plan;
use crate::error::Res;
use crate::model::Catalog;
use crate::plan::Plan;

/// Reads the catalog and the list of plans. Nothing is checked here yet.
pub fn load(catalog_raw: &Val, plans_raw: &Val) -> Res<(Catalog, Vec<Plan>)> {
    let catalog = catalog(catalog_raw)?;
    let plans = list(plans_raw, "decode_load")?
        .iter()
        .map(plan)
        .collect::<Res<Vec<_>>>()?;
    Ok((catalog, plans))
}
