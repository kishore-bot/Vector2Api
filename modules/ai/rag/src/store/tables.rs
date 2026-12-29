//! The tables (`v2-db-use`). The column of the vector and its index are schema
//! steps (`ddl.rs`), because no table of a module can say them.

use v2_db_use::{Col, Table, Tenant};

pub(crate) const DOCUMENTS: &str = "v2_rag_documents";
pub(crate) const CHUNKS: &str = "v2_rag_chunks";
pub(crate) const PENDING: &str = "v2_rag_pending";
pub(crate) const SPACE: &str = "v2_rag_space";

pub(crate) const TENANT: Col = Col::text("tenant");
pub(crate) const ID: Col = Col::uuid("id");
pub(crate) const DOCUMENT: Col = Col::text("document");
pub(crate) const SOURCE: Col = Col::text("source");
pub(crate) const VERSION: Col = Col::int("version");
pub(crate) const DATED: Col = Col::date("dated");
pub(crate) const DIGEST: Col = Col::text("digest");
pub(crate) const MODEL: Col = Col::text("model");
/// A removed document keeps its row, so an older version never brings it back.
pub(crate) const REMOVED: Col = Col::bool("removed");
pub(crate) const COUNT: Col = Col::int("chunks");
pub(crate) const BYTES: Col = Col::int("bytes");
pub(crate) const POSITION: Col = Col::int("position");
pub(crate) const CONTENT: Col = Col::text("content");
/// The user who asked for a queued put.
pub(crate) const USER: Col = Col::text("user_id");
pub(crate) const DAY: Col = Col::date("dated").nullable();
pub(crate) const BODY: Col = Col::text("body");
pub(crate) const NAME: Col = Col::text("name");
pub(crate) const DIMENSIONS: Col = Col::int("dimensions");
pub(crate) const ASKS: Col = Col::int("asks");

pub(crate) fn tables() -> [Table; 4] {
    let documents = Table::new(DOCUMENTS, Tenant::Column(TENANT))
        .key(ID)
        .column(DOCUMENT)
        .column(SOURCE)
        .column(VERSION)
        .column(DATED)
        .column(DIGEST)
        .column(MODEL)
        .column(REMOVED)
        .column(COUNT)
        .column(BYTES)
        .unique(&[DOCUMENT])
        .index(&[SOURCE]);
    let chunks = Table::new(CHUNKS, Tenant::Column(TENANT))
        .key(ID)
        .column(DOCUMENT)
        .column(POSITION)
        .column(CONTENT)
        .unique(&[DOCUMENT, POSITION]);
    let pending = Table::new(PENDING, Tenant::Column(TENANT))
        .key(ID)
        .column(DOCUMENT)
        .column(VERSION)
        .column(SOURCE)
        .column(DAY)
        .column(USER)
        .column(BODY)
        .unique(&[DOCUMENT, VERSION]);
    // One row for the whole database: which model made the vectors. It holds
    // nothing of any tenant.
    let space = Table::new(SPACE, Tenant::NoTenant)
        .key(NAME)
        .column(MODEL)
        .column(DIMENSIONS)
        .column_or(ASKS, 0_i64);
    [documents, chunks, pending, space]
}
