//! What the gateway adds to the wire forms of `v2-llm`: the route as an endpoint,
//! and the price of the tokens.

use crate::profile::Route;
use crate::provider::{Endpoint, Usage};

impl Route {
    pub(crate) fn endpoint(&self) -> Endpoint<'_> {
        Endpoint {
            kind: self.kind,
            base: &self.base,
            key: self.key.as_ref().map(|key| key.expose()),
            model: &self.model,
            plain: false,
            effort: None,
        }
    }
}

pub(crate) trait Reported {
    /// `self`, or `unreported` when the provider said nothing: a call always has
    /// input, so 0 input tokens means that no usage came.
    fn or(self, unreported: Usage) -> Usage;
}

impl Reported for Usage {
    fn or(self, unreported: Usage) -> Usage {
        if self.input == 0 { unreported } else { self }
    }
}

pub(crate) trait Cost {
    /// The cost in micro-units: each kind of token at its own rate.
    fn cost(&self, route: &Route) -> u64;
}

impl Cost for Usage {
    fn cost(&self, route: &Route) -> u64 {
        let fresh = self.input.saturating_sub(self.cached).saturating_sub(self.written);
        let cached_rate = route.cached_price.unwrap_or(route.input_price);
        let written_rate = route.write_price.unwrap_or(route.input_price);
        route
            .input_price
            .saturating_mul(fresh)
            .saturating_add(cached_rate.saturating_mul(self.cached))
            .saturating_add(written_rate.saturating_mul(self.written))
            .saturating_add(route.output_price.saturating_mul(self.output))
    }
}
