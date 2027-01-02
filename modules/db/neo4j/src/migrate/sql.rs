//! The statements of the migrations on Neo4j: Cypher in, the columns `c0`, `c1`,
//! ... as text out. A list is joined with commas.

use std::time::Duration;

use neo4rs::{Graph, Query, Row};
use v2_migrate::Sql;

#[derive(Clone)]
pub(super) struct CommandSql {
    graph: Graph,
}

impl CommandSql {
    pub(super) fn new(graph: Graph) -> Self {
        Self { graph }
    }

    pub(super) fn graph(&self) -> &Graph {
        &self.graph
    }
}

fn cells(row: &Row) -> Vec<String> {
    let mut out = Vec::new();
    loop {
        let column = format!("c{}", out.len());
        if let Ok(text) = row.get::<String>(&column) {
            out.push(text);
        } else if let Ok(list) = row.get::<Vec<String>>(&column) {
            out.push(list.join(","));
        } else {
            return out;
        }
    }
}

impl Sql for CommandSql {
    async fn rows(&mut self, sql: &str, args: &[String]) -> Result<Vec<Vec<String>>, String> {
        let mut query = Query::new(sql.to_owned());
        for (place, arg) in args.iter().enumerate() {
            query = query.param(&format!("p{}", place + 1), arg.as_str());
        }
        // The text of the debug form has the code of the server.
        let mut stream = self.graph.execute(query).await.map_err(|error| format!("{error:?}"))?;
        let mut out = Vec::new();
        while let Some(row) = stream.next().await.map_err(|error| format!("{error:?}"))? {
            out.push(cells(&row));
        }
        Ok(out)
    }

    async fn rows_held(&mut self, statement: &str, renew: &str, every: Duration) -> Result<Vec<Vec<String>>, String> {
        // Another connection of the pool: the statement keeps its own.
        let (graph, renew) = (self.graph.clone(), renew.to_owned());
        let beat = async move {
            loop {
                tokio::time::sleep(every).await;
                // A renewal that fails is seen by the check before the next write.
                let _ = graph.run(Query::new(renew.clone())).await;
            }
        };
        v2_migrate::beside(self.rows(statement, &[]), beat).await
    }

    async fn pause(&mut self, time: Duration) {
        tokio::time::sleep(time).await;
    }
}
