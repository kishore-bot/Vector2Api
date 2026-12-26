//! From a contract to its service and to who uses it.

use v2_studio_format::{Contract, Explain, Place};

use super::names::short;

pub fn place_of<'a>(explain: &'a Explain, id: &str) -> Option<&'a Place> {
    explain
        .units
        .iter()
        .find(|unit| unit.id == id)
        .map(|unit| &unit.at)
}

/// Id and place of each unit that asks for the contract.
pub fn users<'a>(explain: &'a Explain, contract: &Contract) -> Vec<(String, &'a Place)> {
    contract
        .used_by
        .iter()
        .filter_map(|id| Some((id.clone(), place_of(explain, id)?)))
        .collect()
}

/// `word` is the name under the cursor. Definition: the service. References:
/// the users.
pub fn places<'a>(explain: &'a Explain, word: &str, references: bool) -> Vec<&'a Place> {
    let mut found = Vec::new();
    for contract in explain.contracts.iter().filter(|c| short(&c.id) == word) {
        if references {
            found.extend(users(explain, contract).into_iter().map(|user| user.1));
        } else {
            found.extend(
                contract
                    .service
                    .as_deref()
                    .and_then(|id| place_of(explain, id)),
            );
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::places;
    use crate::features::sample;

    #[test]
    fn contract_to_service_and_users() {
        let explain = sample::explain();
        assert_eq!(
            places(&explain, "Payments", false)[0].file,
            "features/payments/service.py"
        );
        assert_eq!(
            places(&explain, "Payments", true)[0].file,
            "features/orders/service.py"
        );
        assert!(places(&explain, "Orders", false).is_empty());
    }
}
