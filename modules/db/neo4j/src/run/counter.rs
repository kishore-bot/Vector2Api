//! Counted keys, from one counter node for each table, as 1.0.0 kept them. The
//! counter runs in a short transaction of its own on its own connections, so it
//! never waits for the transaction that asks, and a gap is allowed.

use std::time::Duration;

use neo4rs::{Error, Graph, Query};
use tokio::sync::OnceCell;
use v2_db::driver::Fault;

use crate::command::{CONSTRAINTS, read};
use crate::cypher::names::{COUNTERS, LOCK};
use crate::cypher::prepare::Rules;
use crate::server::fault::fault;
use crate::value::encode::{integer, string};

const FORBIDDEN: &str = "Neo.ClientError.Security.Forbidden";

const NO_RULE: &str = "the unique rule of the key counters is missing or cannot be read: run \
    \"vector2 db create\" with a user that may change the schema, then start the app again";

pub(crate) struct Counters {
    graph: Graph,
    /// Whether the rule that keeps one counter for each table is there, asked
    /// once. A passing fault is not an answer, so it is asked again after one.
    ready: OnceCell<Result<(), &'static str>>,
    limit: Duration,
}

/// The rule of the counters: two nodes of one table would give one key twice.
pub(crate) fn counter_rule() -> String {
    format!(
        "CREATE CONSTRAINT {COUNTERS}_name IF NOT EXISTS FOR (n:`{COUNTERS}`) REQUIRE n.name IS UNIQUE"
    )
}

impl Counters {
    pub(crate) fn new(graph: Graph, limit: Duration) -> Self {
        Self { graph, ready: OnceCell::new(), limit }
    }

    /// Takes `count` keys of `table` and gives the first one.
    ///
    /// # Errors
    /// The counter cannot be read or written in time.
    pub(crate) async fn take(&self, table: &str, count: usize) -> Result<i64, Fault> {
        let count = i64::try_from(count).map_err(|_| Fault::Form("too many rows".into()))?;
        match tokio::time::timeout(self.limit, self.add(table, count)).await {
            Ok(last) => Ok(last? - count + 1),
            Err(_) => Err(Fault::TooSlow),
        }
    }

    async fn add(&self, table: &str, count: i64) -> Result<i64, Fault> {
        self.ready
            .get_or_try_init(|| self.make_rule())
            .await?
            .map_err(|why| Fault::Broken(why.to_owned()))?;
        // The lock is taken before the number is read, so two writers never read the same one.
        let query = Query::new(format!(
            "MERGE (c:`{COUNTERS}` {{name: $name}}) ON CREATE SET c.seq = 0 \
             SET c.`{LOCK}` = true REMOVE c.`{LOCK}` WITH c SET c.seq = c.seq + $count RETURN c.seq AS c0"
        ))
        .param("name", string(table))
        .param("count", integer(count));
        let mut stream = self.graph.execute(query).await.map_err(failed)?;
        let row = stream.next().await.map_err(failed)?;
        let last = row.ok_or_else(|| Fault::Broken("the key counter gave no row".into()))?;
        while stream.next().await.map_err(failed)?.is_some() {}
        last.get::<i64>("c0")
            .map_err(|error| Fault::Form(format!("the key counter is not a number: {error}")))
    }

    /// Makes the rule. A user that may not change the schema is usual in
    /// production: then the rule only has to be there.
    async fn make_rule(&self) -> Result<Result<(), &'static str>, Fault> {
        match self.graph.run(Query::new(counter_rule())).await {
            Ok(()) => Ok(Ok(())),
            Err(Error::Neo4j(refused)) if refused.code() == FORBIDDEN => self.find_rule().await,
            Err(error) => Err(failed(error)),
        }
    }

    async fn find_rule(&self) -> Result<Result<(), &'static str>, Fault> {
        match self.has_rule().await {
            Ok(true) => Ok(Ok(())),
            Ok(false) => Ok(Err(NO_RULE)),
            // This user may not read the rules either.
            Err(Error::Neo4j(refused)) if refused.code() == FORBIDDEN => Ok(Err(NO_RULE)),
            Err(error) => Err(failed(error)),
        }
    }

    /// Any unique rule on the counter's name counts, whatever it is called.
    async fn has_rule(&self) -> Result<bool, Error> {
        let mut stream = self.graph.execute(Query::new(CONSTRAINTS.to_owned())).await?;
        let mut found = false;
        while let Some(row) = stream.next().await? {
            found |= read(&row, true)
                .is_some_and(|rule| rule.label == COUNTERS && rule.properties == ["name"]);
        }
        Ok(found)
    }
}

fn failed(error: Error) -> Fault {
    fault(&error, &Rules::default())
}
