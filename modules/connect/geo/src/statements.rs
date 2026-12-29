//! The statements and schema steps of every layer as `db.fixed/1` takes them.
//! Its texts are `&'static str`, so they are made once, at the open of the
//! module, from names that `layer.rs` checked, and kept for the life of the
//! process. No text is ever made for a request.

use v2_db_use::{Ddl, Fixed, Fun, Kind};

use crate::layer::Layer;
use crate::sql::{self, Bounds};

fn keep(text: String) -> &'static str {
    Box::leak(text.into_boxed_str())
}

/// The statements of one layer.
#[derive(Clone, Copy)]
pub(crate) struct Funs {
    pub(crate) put: Fun,
    pub(crate) get: Fun,
    pub(crate) within: Fun,
    pub(crate) nearest: Fun,
    /// In the order of `sql::RELATIONS`.
    pub(crate) matching: [Fun; 3],
    /// All, one box, across the antimeridian; only for a published layer.
    pub(crate) items: Option<[Fun; 3]>,
}

pub(crate) const COLUMNS: Fun = Fun("columns");
pub(crate) const POSTGIS: Fun = Fun("postgis");

/// The key, the distance and the shape; `get` and `items` add the properties.
const FOUND: &[Kind] = &[Kind::Text, Kind::Float, Kind::Text];
const ROW: &[Kind] = &[Kind::Text, Kind::Float, Kind::Text, Kind::Text];

pub(crate) struct Made {
    pub(crate) statements: Vec<Fixed>,
    pub(crate) steps: Vec<Ddl>,
    pub(crate) funs: Vec<Funs>,
}

pub(crate) fn make(layers: &[Layer]) -> Made {
    let mut statements = vec![
        Fixed::new(COLUMNS, sql::COLUMNS, &[Kind::Text, Kind::Text]),
        Fixed::new(POSTGIS, sql::POSTGIS, &[Kind::Text]),
    ];
    let mut steps = vec![Ddl::new("postgis", sql::EXTENSION)];
    let mut funs = Vec::with_capacity(layers.len());
    // Two layers may show one column; its steps run once.
    let mut named = Vec::new();
    for layer in layers {
        let mut add = |word: &str, text: String, kinds: &'static [Kind]| {
            let fun = Fun(keep(format!("{}.{word}", layer.name)));
            statements.push(Fixed::new(fun, keep(text), kinds));
            fun
        };
        funs.push(Funs {
            put: add("put", sql::put(layer), &[]),
            get: add("get", sql::get(layer), ROW),
            within: add("within", sql::near(layer, true), FOUND),
            nearest: add("nearest", sql::near(layer, false), FOUND),
            matching: sql::RELATIONS.map(|(word, function)| add(word, sql::matching(layer, function), FOUND)),
            items: layer.publish.then(|| {
                [("items", Bounds::All), ("box", Bounds::One), ("across", Bounds::Across)]
                    .map(|(word, bounds)| add(word, sql::items(layer, bounds), ROW))
            }),
        });
        for (name, text) in sql::steps(layer) {
            if !named.contains(&name) {
                steps.push(Ddl::new(keep(name.clone()), keep(text)));
                named.push(name);
            }
        }
    }
    Made { statements, steps, funs }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use v2_db::{fixed_text, rules};

    use super::*;
    use crate::layer::tests::parks;

    fn all(layer: &Layer) -> Vec<(String, bool)> {
        let mut found = vec![(sql::put(layer), false), (sql::get(layer), true)];
        found.extend([true, false].map(|within| (sql::near(layer, within), true)));
        found.extend(sql::RELATIONS.map(|(_, function)| (sql::matching(layer, function), true)));
        found.extend([Bounds::All, Bounds::One, Bounds::Across].map(|bounds| (sql::items(layer, bounds), true)));
        found
    }

    fn layers() -> [Layer; 2] {
        let mut full = parks();
        full.srid = 25_832;
        full.deleted = Some("deleted_at".into());
        full.time = Some("seen".into());
        [parks(), full]
    }

    #[test]
    fn every_statement_holds_the_tenant_and_the_database_takes_it() {
        for layer in layers() {
            for (text, reads) in all(&layer) {
                assert!(text.contains(r#"t."tenant_id" = :tenant"#), "{text}");
                let read = fixed_text::read(&text, true).unwrap_or_else(|why| panic!("{why}: {text}"));
                assert_eq!(read.writes, !reads, "{text}");
                // Else a search would empty `@cached` of its table.
                assert_eq!(fixed_text::only_reads(&text), reads, "{text}");
            }
        }
        for text in [sql::COLUMNS, sql::POSTGIS] {
            assert!(fixed_text::read(text, true).is_ok(), "{text}");
        }
    }

    /// `db.fixed/1` refuses a ruled table by its name, so every text must show it.
    #[test]
    fn a_table_with_only_is_found_in_every_statement() {
        let ruled = [Arc::<str>::from("parks")];
        for layer in layers() {
            for (text, _) in all(&layer) {
                assert_eq!(rules::named_table(&text, &ruled), Some("parks"), "{text}");
            }
        }
    }

    #[test]
    fn deleted_rows_are_left_out_everywhere() {
        let [_, full] = layers();
        for (text, _) in all(&full) {
            assert!(text.contains(r#"t."deleted_at" IS NULL"#), "{text}");
        }
    }

    #[test]
    fn a_box_across_the_antimeridian_is_two_boxes() {
        let text = sql::items(&parks(), Bounds::Across);
        assert!(text.contains("$3::float8, $4::float8, 180") && text.contains("(-180, $4::float8, $5::float8"), "{text}");
        assert!(text.contains(r#"t."shape" IS NULL OR"#), "{text}");
    }

    #[test]
    fn another_reference_system_is_compared_and_indexed_in_wgs_84() {
        let [_, full] = layers();
        let expression = r#"ST_Transform(t."shape", 4326)"#;
        assert!(sql::items(&full, Bounds::One).contains(&format!("ST_Intersects({expression}, ST_MakeEnvelope")));
        assert!(sql::matching(&full, "ST_Touches").contains(&format!("ST_Touches({expression}, ST_SetSRID")));
        let [_, (_, index), (_, metres)] = sql::steps(&full);
        assert!(index.ends_with(r#"gist (ST_Transform("shape", 4326))"#), "{index}");
        assert!(metres.ends_with(r#"gist ((ST_Transform("shape", 4326)::geography))"#), "{metres}");
    }

    #[test]
    fn every_step_is_allowed_and_a_changed_layer_gets_new_names() {
        let made = make(&[parks()]);
        assert_eq!((made.statements.len(), made.steps.len()), (12, 4));
        let mut twin = parks();
        twin.name = "twin".into();
        assert_eq!(make(&[parks(), twin]).steps.len(), 4);
        let mut other = parks();
        other.srid = 3857;
        for ((name, text), (changed, _)) in sql::steps(&parks()).into_iter().zip(sql::steps(&other)) {
            assert!(fixed_text::ddl(&name, &text).is_ok(), "{name} {text}");
            assert_ne!(name, changed);
        }
    }
}
