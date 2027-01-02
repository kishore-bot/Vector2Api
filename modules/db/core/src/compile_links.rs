//! The two filters that the engine writes on its own: a compare with an encrypted
//! field, and the owned rule of a written link.

use crate::compile::Build;
use crate::datum::Datum;
use crate::error::Res;
use crate::model::{FieldId, Kind, ModelId};
use crate::op::{Filter, Owned, Slot};
use crate::plan::{Sign, Value};
use crate::program::Source;
use crate::seal::Column;

impl<'a> Build<'a> {
    /// `==` and `!=` on an encrypted field ask the hash beside it, with every key.
    pub(crate) fn blind_filter(&mut self, model: ModelId, field: FieldId, sign: Sign, value: &Value) -> Res<Filter> {
        let owner = self.model(model)?;
        let beside = owner.blind_of(field).ok_or_else(|| self.fail("an encrypted field cannot be compared"))?;
        if let Value::Const(Datum::Null) = value {
            return Ok(Filter::Null { field: beside, empty: sign == Sign::Equal });
        }
        let src = Source::BlindAll { of: Box::new(self.source(value)?), column: Column::of(owner, field) };
        let mut found = Filter::In { field: beside, slot: self.slot_for(src, Some(Kind::Text)) };
        // `!=` keeps the rows without a value, as on a plain field: `NOT IN`
        // alone leaves them out.
        if self.field(model, field)?.nullable {
            found = Filter::All(vec![Filter::Null { field: beside, empty: false }, found]);
        }
        Ok(match sign {
            Sign::Equal => found,
            Sign::NotEqual => Filter::Not(Box::new(found)),
            _ => return Err(self.fail("an encrypted field is compared with == and != only")),
        })
    }

    /// The owned rule: a written link must point to a row of the same tenant that the
    /// rules of `only` let the caller see. The
    /// engine adds it here, so no step can leave it out.
    pub fn owned(&mut self, written: &[(FieldId, Slot)], model: ModelId, many: bool) -> Res<Vec<Owned>> {
        let mut out = Vec::new();
        for (field_id, slot) in written {
            let field = self.field(model, *field_id)?;
            let Some(reference) = field.refers else {
                continue;
            };
            let target = self.model(reference.model)?;
            let links = self.links;
            let ruled = links.iter().any(|(model, _)| *model == reference.model);
            // A removed row (soft delete) is one that nobody may link to.
            // A database that takes a link to "eur " for the key "eur" needs the look too.
            let loose = self.habits.loose_links && self.field(reference.model, target.key)?.kind == Kind::Text;
            if target.tenant.is_none() && target.deleted.is_none() && !ruled && !loose {
                continue;
            }
            let key = target.key;
            let mut parts = self.base(reference.model)?;
            parts.push(if many {
                Filter::In { field: key, slot: *slot }
            } else {
                Filter::Compare {
                    field: key,
                    sign: Sign::Equal,
                    slot: *slot,
                }
            });
            for (_, cond) in links.iter().filter(|(model, _)| *model == reference.model) {
                let outer = self.model_now.replace(reference.model);
                let odd = std::mem::replace(&mut self.odd_not, false);
                let filter = self.filter(cond);
                self.model_now = outer;
                self.odd_not = odd;
                parts.extend(filter?);
            }
            out.push(Owned {
                model: reference.model,
                field: *field_id,
                filter: Filter::All(parts),
            });
        }
        Ok(out)
    }
}
