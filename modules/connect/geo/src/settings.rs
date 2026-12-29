//! The `[geo]` section and its layers, `[geo.NAME]` with `kind = "geo"`. A layer
//! says which column of a table of the app holds shapes. Every name ends up in
//! SQL, so only plain lower-case names are taken.

use v2_sdk::{Args, Error, Settings, Val, settings};

use crate::layer::{Layer, layer};

/// Ten statements for each layer, and `db.fixed/1` takes 256.
pub(crate) const MOST_LAYERS: usize = 20;
/// Half the way around the Earth, in metres.
pub(crate) const MOST_METRES: f64 = 20_037_500.0;

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    /// The entry of `[db]`; "" is `[db]`.
    pub(crate) database: String,
    /// The path of OGC API Features; without it there is none.
    pub(crate) ogc: Option<String>,
    pub(crate) title: String,
    /// Items of a page without `limit`, and the most of one.
    pub(crate) page: i64,
    pub(crate) most: i64,
    /// The most points of a shape that the app gives.
    pub(crate) points: usize,
    /// The widest and highest `bbox`, in degrees.
    pub(crate) box_degrees: f64,
    pub(crate) layers: Vec<Layer>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            database: String::new(),
            ogc: None,
            title: "Features".into(),
            page: 10,
            most: 1000,
            points: 10_000,
            box_degrees: 360.0,
            layers: Vec::new(),
        }
    }
}

pub(crate) fn refuse(place: &str, message: impl std::fmt::Display) -> Error {
    Error::refused("bad_settings", format!("[{place}] {message}"))
}

const KEYS: [&str; 6] = ["database", "ogc", "title", "page", "most", "points"];

impl Config {
    pub(crate) fn from_pairs(pairs: Vec<(String, Val)>) -> Result<Self, Error> {
        let mut made = Self::default();
        let mut others = Vec::new();
        for (key, value) in pairs {
            match key.as_str() {
                "folder" | "flavor" => {}
                "database" => made.database = settings::text("geo", &key, value)?,
                "title" => made.title = settings::text("geo", &key, value)?,
                "page" => made.page = settings::int("geo", &key, &value, 1..=10_000)?,
                "most" => made.most = settings::int("geo", &key, &value, 1..=10_000)?,
                "points" => made.points = settings::int("geo", &key, &value, 4..=100_000)? as usize,
                "box" => made.box_degrees = settings::int("geo", &key, &value, 1..=360)? as f64,
                "ogc" => {
                    let path = settings::text("geo", &key, value)?;
                    if !path.starts_with('/') || path.ends_with('/') || path.contains(['?', '#', '\\', ' ', '{']) {
                        return Err(refuse("geo", "ogc must be a path such as \"/ogc\", without / at the end"));
                    }
                    made.ogc = Some(path);
                }
                "entries" => {
                    for (name, pairs) in settings::entries("geo", value)? {
                        made.layers.push(layer(&name, pairs)?);
                    }
                }
                _ => others.push(key),
            }
        }
        // The engine also sends each [geo.NAME] as the key NAME of the section.
        if let Some(other) = others.iter().find(|key| !made.layers.iter().any(|layer| layer.name == **key)) {
            let keys = KEYS.join(", ");
            return Err(refuse("geo", format_args!("has {other}. Its keys are {keys} and box; a layer is [geo.NAME] with kind = \"geo\"")));
        }
        if made.layers.is_empty() || made.layers.len() > MOST_LAYERS {
            return Err(refuse("geo", format_args!("needs 1 to {MOST_LAYERS} layers, each one [geo.NAME] with kind = \"geo\"")));
        }
        if made.ogc.is_some() && !made.layers.iter().any(|layer| layer.publish) {
            return Err(refuse("geo", "ogc is set but no layer says publish = true; publish one or remove ogc"));
        }
        made.page = made.page.min(made.most);
        Ok(made)
    }

    pub(crate) fn layer(&self, name: &str) -> Option<(usize, &Layer)> {
        self.layers.iter().enumerate().find(|(_, layer)| layer.name == name)
    }
}

impl Settings for Config {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        Self::from_pairs(settings::pairs("geo", args)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layer::tests::pairs;

    fn section(extra: &[(&str, Val)]) -> Vec<(String, Val)> {
        let entry: Vec<Val> = pairs().into_iter().map(|(key, value)| Val::list([Val::from(key.as_str()), value])).collect();
        let entries = Val::list([Val::list([Val::from("parks"), Val::list(entry)])]);
        let mut made = vec![("entries".to_owned(), entries), ("parks".to_owned(), Val::Null)];
        made.extend(extra.iter().map(|(key, value)| ((*key).to_owned(), value.clone())));
        made
    }

    #[test]
    fn a_layer_and_the_limits_are_read() {
        let made = Config::from_pairs(section(&[("most", Val::Int(5)), ("page", Val::Int(50))])).unwrap();
        assert_eq!((made.page, made.most, made.layers.len()), (5, 5, 1));
        assert!(made.layer("parks").is_some() && made.layer("x").is_none());
    }

    #[test]
    fn wrong_sections_are_refused() {
        assert!(Config::from_pairs(Vec::new()).is_err(), "no layer");
        for extra in [("nonsense", Val::Int(1)), ("ogc", Val::from("/ogc/")), ("ogc", Val::from("/ogc")), ("most", Val::Int(0))] {
            assert!(Config::from_pairs(section(std::slice::from_ref(&extra))).is_err(), "{extra:?}");
        }
    }
}
