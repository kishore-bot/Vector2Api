//! A remove looks also at a model that no `@db` function uses but that points to
//! the removed one.

use v2_db::driver::Driver;
use v2_db::model::{Catalog, Kind, ModelId, OnDelete, Reference};
use v2_db::op::{Filter, Op};

use super::{catalog, field};
use crate::driver::MongoDriver;
use crate::settings::Settings;

#[test]
fn a_remove_asks_a_model_that_only_points_to_it() {
    let pairs: Vec<(String, String)> = [("host", "127.0.0.1"), ("name", "unused"), ("tls", "off")]
        .iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect();
    let settings = Settings::parse("", &pairs, std::path::Path::new("/")).expect("an entry");
    let driver = MongoDriver::new(settings);
    let used = catalog();
    let mut link = field("task", Kind::Int, false, None);
    link.refers = Some(Reference { model: ModelId(0), on_delete: OnDelete::Restrict });
    let mut notes = used.models[0].clone();
    (notes.name, notes.table) = ("Note".into(), "vector2_test_notes".into());
    notes.fields = vec![notes.fields[0].clone(), link];
    let mut all = used.clone();
    all.models.push(notes);
    driver.referring(&all);
    let remove = Op::Delete { model: ModelId(0), filter: Filter::All(Vec::new()) };
    let statement = driver.prepare(&used, &remove).expect("prepared");
    assert!(format!("{statement:?}").contains("vector2_test_notes"), "{statement:?}");
    // Another owner of the entry, with other models, keeps to its own.
    let mut own: Catalog = catalog();
    own.models[0].table = "v2_module_rows".into();
    let statement = driver.prepare(&own, &remove).expect("prepared");
    assert!(!format!("{statement:?}").contains("vector2_test_notes"), "{statement:?}");
}
