//! What no fixed text is needed for: the queued puts and the vector space.

use v2_db_use::{Arg, Fun, Function, find, put, remove};

use crate::store::tables::*;

pub(crate) const QUEUE: Fun = Fun("queue");
pub(crate) const QUEUED: Fun = Fun("queued");
/// Removes the queued puts of a document up to a version.
pub(crate) const UNQUEUE: Fun = Fun("unqueue");
pub(crate) const CLAIM_SPACE: Fun = Fun("claim_space");
pub(crate) const SPACE_OF: Fun = Fun("space_of");

const A_DOCUMENT: Arg = Arg::of("document", DOCUMENT);
const A_VERSION: Arg = Arg::of("version", VERSION);
const A_SOURCE: Arg = Arg::of("source", SOURCE);
const A_DAY: Arg = Arg::of("dated", DAY).optional();
const A_USER: Arg = Arg::of("user", USER);
const A_BODY: Arg = Arg::of("body", BODY);
const A_NAME: Arg = Arg::of("name", NAME);
const A_MODEL: Arg = Arg::of("model", MODEL);
const A_DIMENSIONS: Arg = Arg::of("dimensions", DIMENSIONS);

pub(crate) fn functions() -> Vec<Function> {
    let mut all = vec![
        Function::new(QUEUE, &[A_DOCUMENT, A_VERSION, A_SOURCE, A_DAY, A_USER, A_BODY])
            .then(
                put(PENDING, &[DOCUMENT, VERSION])
                    .set(DOCUMENT.set(A_DOCUMENT))
                    .set(VERSION.set(A_VERSION))
                    .set(SOURCE.set(A_SOURCE))
                    .set(DAY.set(A_DAY))
                    .set(USER.set(A_USER))
                    .set(BODY.set(A_BODY))
                    .update(BODY.set(A_BODY))
                    .update(SOURCE.set(A_SOURCE))
                    .update(DAY.set(A_DAY))
                    .update(USER.set(A_USER)),
            )
            .gives(&[ID]),
        Function::new(QUEUED, &[A_DOCUMENT, A_VERSION])
            .then(find(PENDING).when(DOCUMENT.eq(A_DOCUMENT)).when(VERSION.eq(A_VERSION)).limit(1))
            .gives(&[SOURCE, DAY, USER, BODY]),
        Function::new(UNQUEUE, &[A_DOCUMENT, A_VERSION])
            .then(remove(PENDING).when(DOCUMENT.eq(A_DOCUMENT)).when(VERSION.le(A_VERSION)))
            .gives_count(),
        // The first start writes the row; a later one only counts.
        Function::new(CLAIM_SPACE, &[A_NAME, A_MODEL, A_DIMENSIONS])
            .then(
                put(SPACE, &[NAME])
                    .set(NAME.set(A_NAME))
                    .set(MODEL.set(A_MODEL))
                    .set(DIMENSIONS.set(A_DIMENSIONS))
                    .update(ASKS.set(ASKS.plus(1))),
            )
            .gives(&[NAME]),
        Function::new(SPACE_OF, &[A_NAME])
            .then(find(SPACE).when(NAME.eq(A_NAME)).limit(1))
            .gives(&[MODEL, DIMENSIONS]),
    ];
    all.extend(crate::person::functions());
    all
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_tables_and_functions_pass_the_checks_of_the_database_module() {
        let made = v2_db_use::Schema::new("rag", &crate::store::tables::tables(), &super::functions());
        assert!(made.is_ok(), "{:?}", made.err());
    }
}
