//! What `split` and `join` need to know of the app, taken from what `explain`
//! says. It is read from the app as the engine read it, never guessed from text.

use v2_studio_format::Explain;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FeatureFacts {
    pub name: String,
    pub needs: Vec<String>,
}

/// Something that one feature owns and others touch.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Link {
    pub name: String,
    /// The feature that owns it. Empty: no feature.
    pub owner: String,
    /// The features that read, ask or receive it.
    pub used_by: Vec<String>,
    /// For an event: stored until it is delivered.
    pub durable: bool,
    /// For an event: the features that send it.
    pub sent_by: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Facts {
    /// `[shape] kind` as the app runs.
    pub shape: String,
    pub features: Vec<FeatureFacts>,
    pub tables: Vec<Link>,
    pub contracts: Vec<Link>,
    pub events: Vec<Link>,
}

impl Facts {
    pub fn of(atlas: &Explain) -> Self {
        // `feature.Class.method`: the feature of a unit, else the first part.
        let feature = |id: &String| -> String {
            let unit = atlas.units.iter().find(|unit| {
                id.strip_prefix(unit.id.as_str())
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
            });
            match unit.and_then(|unit| unit.feature.clone()) {
                Some(found) => found,
                None => id.split('.').next().unwrap_or_default().to_owned(),
            }
        };
        let features = |ids: &[String]| -> Vec<String> {
            let mut found: Vec<String> = ids
                .iter()
                .map(&feature)
                .filter(|name| atlas.features.iter().any(|one| one.name == *name))
                .collect();
            found.sort();
            found.dedup();
            found
        };
        Self {
            shape: atlas.shape.clone(),
            features: atlas
                .features
                .iter()
                .map(|one| FeatureFacts {
                    name: one.name.clone(),
                    needs: one.needs.clone(),
                })
                .collect(),
            tables: atlas
                .tables
                .iter()
                .map(|table| Link {
                    name: table.name.clone(),
                    owner: table.feature.clone().unwrap_or_default(),
                    used_by: features(&table.used_by),
                    ..Link::default()
                })
                .collect(),
            contracts: atlas
                .contracts
                .iter()
                .map(|contract| Link {
                    name: contract.id.clone(),
                    owner: contract.feature.clone().unwrap_or_default(),
                    used_by: features(&contract.used_by),
                    ..Link::default()
                })
                .collect(),
            events: atlas
                .events
                .iter()
                .map(|event| Link {
                    name: event.id.clone(),
                    owner: feature(&event.id),
                    used_by: features(&event.received_by),
                    durable: event.durable,
                    sent_by: features(&event.sent_by),
                })
                .collect(),
        }
    }
}
