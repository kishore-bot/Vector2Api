//! The rule of a subscription: one root field, and it is a stream route.

use super::Node;
use crate::lang::Refusal;

pub(super) fn one_root(roots: &[Node]) -> Result<(), Refusal> {
    match roots {
        [root] if root.live && root.operation.is_some() => Ok(()),
        _ => Err(Refusal::Invalid(
            "a subscription takes exactly one field of Subscription. Use one subscribe message for each".into(),
        )),
    }
}
