//! PostgreSQL syntax policy for handwritten SQL.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};

use pg_query::NodeEnum as Ast;
use pg_query::protobuf::{self as ast, Node, Token};
use pyo3::{exceptions::PyValueError, prelude::*};

const MAX_BYTES: usize = 32 * 1024;
const MAX_TOKENS: usize = 1024;
const MAX_DEPTH: usize = 24;
const ACCEPTED_STATEMENTS: usize = 128;
const MAX_COLUMN_CHECKS: usize = 32;

struct Accepted {
    text: Box<str>,
    allow_all: bool,
    admin: bool,
    plan: Arc<Guarded>,
}

#[derive(Default)]
struct Guarded {
    rewritten: Option<String>,
    checks: Vec<String>,
    references: String,
    /// The statement answers with rows: it is no write without RETURNING.
    gives_rows: bool,
}

static ACCEPTED: Mutex<VecDeque<Accepted>> = Mutex::new(VecDeque::new());

/// Check one SQL statement before it is sent to the database.
#[pyfunction]
pub(crate) fn guard_sql(sql: &str, allow_all: bool, admin: bool) -> PyResult<()> {
    column_checks(sql, allow_all, admin).map(|_| ())
}

/// Returns the rewritten statement and any separate proofs for unsupported rewrites.
#[pyfunction]
pub(crate) fn guarded_columns(
    sql: &str,
    allow_all: bool,
    admin: bool,
) -> PyResult<(Option<String>, Vec<String>, String, bool)> {
    column_checks(sql, allow_all, admin).map(|plan| {
        (
            plan.rewritten.clone(),
            plan.checks.clone(),
            plan.references.clone(),
            plan.gives_rows,
        )
    })
}

fn column_checks(sql: &str, allow_all: bool, admin: bool) -> PyResult<Arc<Guarded>> {
    {
        let mut cache = ACCEPTED.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(index) = cache.iter().position(|item| {
            item.allow_all == allow_all && item.admin == admin && item.text.as_ref() == sql
        }) {
            let item = cache.remove(index).expect("position in locked cache");
            let plan = Arc::clone(&item.plan);
            cache.push_front(item);
            return Ok(plan);
        }
    }
    let plan = Arc::new(check_sql(sql, allow_all, admin).map_err(PyValueError::new_err)?);
    let mut cache = ACCEPTED.lock().unwrap_or_else(PoisonError::into_inner);
    if cache.len() == ACCEPTED_STATEMENTS {
        cache.pop_back();
    }
    cache.push_front(Accepted {
        text: sql.into(),
        allow_all,
        admin,
        plan: Arc::clone(&plan),
    });
    Ok(plan)
}

const REFUSED: &str = "SQL statement rejected by the guard";

fn check_sql(sql: &str, allow_all: bool, admin: bool) -> Result<Guarded, String> {
    let (offset, with_clause) = check_tokens(sql).ok_or(REFUSED)?;
    let parsed = pg_query::parse(sql, 0).map_err(|_| REFUSED)?;
    let [statement] = parsed.protobuf.stmts.as_slice() else {
        return Err(REFUSED.into());
    };

    let policy = Policy {
        allow_all,
        admin,
        columns: RefCell::new(Columns::default()),
        ctes: RefCell::new(Vec::new()),
    };
    if policy
        .statement(statement.stmt.as_deref().ok_or(REFUSED)?, 0)
        .is_none()
    {
        return Err(policy
            .columns
            .into_inner()
            .refusal
            .unwrap_or_else(|| REFUSED.into()));
    }
    let returning = match statement.stmt.as_ref().and_then(|node| node.node.as_ref()) {
        Some(Ast::InsertStmt(query)) => query.returning_clause.is_some(),
        Some(Ast::UpdateStmt(query)) => query.returning_clause.is_some(),
        Some(Ast::DeleteStmt(query)) => query.returning_clause.is_some(),
        _ => true,
    };
    let mut plan = policy
        .columns
        .into_inner()
        .guard(sql, offset, with_clause)?;
    plan.gives_rows = returning;
    Ok(plan)
}

fn check_tokens(sql: &str) -> Option<(Option<usize>, bool)> {
    if sql.len() > MAX_BYTES {
        return None;
    }
    let scanned = pg_query::scan(sql).ok()?;
    if scanned.tokens.len() > MAX_TOKENS {
        return None;
    }
    let mut delimiters = 0_usize;
    let mut ended = false;
    let mut has_sql = false;
    let mut offset = None;
    let mut with_clause = false;
    let mut explain = false;
    let mut parenthesized = false;
    let mut with_pending = false;
    for token in scanned.tokens {
        let kind = Token::try_from(token.token).ok()?;
        if matches!(kind, Token::SqlComment | Token::CComment) {
            continue;
        }
        if ended {
            return None;
        }
        if !has_sql && kind == Token::Explain {
            explain = true;
        } else if !has_sql && kind == Token::Ascii40 {
            parenthesized = true;
        } else if offset.is_none()
            && !parenthesized
            && (!explain
                || delimiters == 0
                    && matches!(
                        kind,
                        Token::With
                            | Token::Select
                            | Token::Insert
                            | Token::Update
                            | Token::DeleteP
                    ))
        {
            let end = usize::try_from(token.end).ok()?;
            if kind == Token::With {
                // Next real token could be RECURSIVE. Keep both keywords ahead
                // of the new definitions.
                offset = Some(end);
                with_clause = true;
                with_pending = true;
            } else {
                offset = Some(usize::try_from(token.start).ok()?);
            }
        } else if with_pending {
            with_pending = false;
            if kind == Token::Recursive {
                offset = Some(usize::try_from(token.end).ok()?);
            }
        }
        match kind {
            Token::Ascii40 | Token::Ascii91 => {
                delimiters += 1;
                if delimiters > MAX_DEPTH {
                    return None;
                }
            }
            Token::Ascii41 | Token::Ascii93 => delimiters = delimiters.checked_sub(1)?,
            Token::Ascii59 => {
                if !has_sql || delimiters != 0 {
                    return None;
                }
                ended = true;
            }
            Token::Sconst => {
                // Ordinary literals must tokenize the same way even if the server
                // has standard_conforming_strings disabled.
                let literal =
                    sql.get(usize::try_from(token.start).ok()?..usize::try_from(token.end).ok()?)?;
                if literal.starts_with('\'') && literal.contains('\\') {
                    return None;
                }
            }
            _ => {}
        }
        has_sql = true;
    }
    (has_sql && delimiters == 0).then_some((offset, with_clause))
}

struct Policy {
    allow_all: bool,
    admin: bool,
    columns: RefCell<Columns>,
    ctes: RefCell<Vec<BTreeMap<String, Projection>>>,
}

#[derive(Default)]
struct Columns {
    referenced: BTreeSet<(String, String, String)>,
    sources: BTreeMap<(String, String), Vec<Source>>,
    relation_names: BTreeSet<String>,
    recursive_ctes: BTreeSet<String>,
    opaque: bool,
    refusal: Option<String>,
}

#[derive(Clone, Ord, PartialOrd, Eq, PartialEq)]
struct Relation {
    schema: String,
    name: String,
}

impl Relation {
    fn from_range(relation: &ast::RangeVar) -> Self {
        Self {
            schema: relation.schemaname.clone(),
            name: relation.relname.clone(),
        }
    }

    fn sql(&self) -> String {
        if self.schema.is_empty() {
            identifier(&self.name)
        } else {
            format!("{}.{}", identifier(&self.schema), identifier(&self.name))
        }
    }
}

#[derive(Clone, Default)]
struct Projection {
    names: BTreeSet<String>,
    wildcard: Option<Relation>,
    has_star: bool,
}

enum Source {
    Relation(Relation),
    Projection(Projection),
}

impl Columns {
    fn add(&mut self, name: &str, source: Source) {
        self.add_in("", name, source);
    }

    fn add_in(&mut self, schema: &str, name: &str, source: Source) {
        self.relation_names.insert(name.into());
        self.sources
            .entry((schema.into(), name.into()))
            .or_default()
            .push(source);
    }

    fn relation(&mut self, name: &str, relation: &ast::RangeVar) {
        self.add(name, Source::Relation(Relation::from_range(relation)));
        if relation.alias.is_none() && name == relation.relname && !relation.schemaname.is_empty() {
            self.add_in(
                &relation.schemaname,
                name,
                Source::Relation(Relation::from_range(relation)),
            );
        }
    }

    fn guard(self, sql: &str, offset: Option<usize>, with_clause: bool) -> Result<Guarded, String> {
        let mut relations = BTreeMap::<(Relation, bool), BTreeSet<String>>::new();
        let mut references = Vec::new();
        for (schema, qualifier, column) in self.referenced {
            let reference = if schema.is_empty() {
                format!("{qualifier:?}.{column:?}")
            } else {
                format!("{schema:?}.{qualifier:?}.{column:?}")
            };
            if self.opaque {
                return Err(format!(
                    "Cannot prove {reference}. Use a named source with an explicit column list."
                ));
            }
            // Reject any interpretation we cannot prove, including aliases reused across scopes.
            let sources = self.sources.get(&(schema, qualifier.clone())).ok_or_else(|| {
                format!("Cannot prove {reference}. Use a table or subquery alias from the FROM clause.")
            })?;
            for source in sources {
                let proof = match source {
                    Source::Projection(fields) if fields.names.contains(&column) => continue,
                    Source::Projection(fields) if let Some(relation) = &fields.wildcard => {
                        (relation.clone(), true)
                    }
                    Source::Projection(fields) if fields.has_star => {
                        return Err(format!(
                            "Cannot prove {reference}. List the columns instead of * in {qualifier:?}."
                        ));
                    }
                    Source::Projection(_) => {
                        return Err(format!(
                            "Cannot prove {reference}. List or name the output column in {qualifier:?}."
                        ));
                    }
                    Source::Relation(relation) => (relation.clone(), false),
                };
                relations.entry(proof).or_default().insert(column.clone());
                if references.last() != Some(&reference) {
                    references.push(reference.clone());
                }
            }
        }

        if relations.is_empty() {
            return Ok(Guarded::default());
        }
        if relations.values().map(BTreeSet::len).sum::<usize>() > MAX_COLUMN_CHECKS {
            return Err("Use at most 32 qualified column checks in one statement.".into());
        }
        let references = references.join(", ");
        let recursive_conflict = relations.keys().any(|(relation, _)| {
            relation.schema.is_empty() && self.recursive_ctes.contains(&relation.name)
        });
        let checks: Vec<_> = relations
            .into_iter()
            .map(|((relation, wildcard), fields)| {
                let mut alias = "vector_column_guard".to_owned();
                while fields.contains(&alias) {
                    alias.push('_');
                }
                let fields = fields
                    .into_iter()
                    .map(|field| identifier(&field))
                    .collect::<Vec<_>>();
                let mut table = relation.sql();
                if wildcard {
                    // Only columns that survive star expansion may be referenced
                    // through a projection. This excludes system columns.
                    table = format!("(SELECT * FROM {table})");
                }
                // An unqualified field is never a function call. Keep the table
                // alias distinct so it cannot resolve as a whole-row expression.
                format!("SELECT {} FROM {table} AS {alias}", fields.join(", "))
            })
            .collect();
        let Some(offset) = offset.filter(|_| !recursive_conflict) else {
            return Ok(Guarded {
                checks,
                references,
                ..Guarded::default()
            });
        };

        // Prepending the proof CTEs keeps them outside the visibility of user
        // CTEs. PostgreSQL binds even unused CTEs, and rebinds the proof and
        // the caller's SQL together when the prepared statement is invalidated.
        let mut names = (0..)
            .map(|i| format!("vector_column_proof_{i}"))
            .filter(|name| !self.relation_names.contains(name));
        let proofs: Vec<_> = checks
            .iter()
            .map(|check| {
                let name = names.next().expect("more names than bounded relations");
                format!("{name} AS ({check})")
            })
            .collect();
        let (head, body) = sql.split_at(offset);
        let rewritten = if with_clause {
            format!("{head} {}, {body}", proofs.join(", "))
        } else {
            format!("{head}WITH {} {body}", proofs.join(", "))
        };
        Ok(Guarded {
            rewritten: Some(rewritten),
            references,
            ..Guarded::default()
        })
    }
}

fn identifier(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn string(node: &Node) -> Option<&str> {
    let Ast::String(value) = node.node.as_ref()? else {
        return None;
    };
    Some(&value.sval)
}

fn projection_aliases(alias: &[Node]) -> BTreeSet<String> {
    alias.iter().filter_map(string).map(str::to_owned).collect()
}

impl Policy {
    fn projected_columns(&self, query: Option<&Node>, aliases: &[Node]) -> Projection {
        let mut projection = Projection {
            names: projection_aliases(aliases),
            ..Projection::default()
        };
        if !aliases.is_empty() {
            return projection;
        }
        let (targets, sources) = match query.and_then(|node| node.node.as_ref()) {
            Some(Ast::SelectStmt(query)) if query.larg.is_none() && query.with_clause.is_none() => {
                (&query.target_list[..], &query.from_clause[..])
            }
            Some(Ast::SelectStmt(query)) => (select_targets(query), &[][..]),
            Some(Ast::InsertStmt(query)) => {
                (returning_targets(query.returning_clause.as_ref()), &[][..])
            }
            Some(Ast::UpdateStmt(query)) => {
                (returning_targets(query.returning_clause.as_ref()), &[][..])
            }
            Some(Ast::DeleteStmt(query)) => {
                (returning_targets(query.returning_clause.as_ref()), &[][..])
            }
            _ => return projection,
        };
        for target in targets {
            let Some(Ast::ResTarget(target)) = &target.node else {
                continue;
            };
            if !target.name.is_empty() {
                projection.names.insert(target.name.clone());
                continue;
            }
            let Some(value) = target.val.as_deref().and_then(|value| value.node.as_ref()) else {
                continue;
            };
            match value {
                Ast::ColumnRef(column) if let Some(field) = column.fields.last() => {
                    if let Some(name) = string(field) {
                        projection.names.insert(name.into());
                    } else if matches!(field.node, Some(Ast::AStar(_))) {
                        projection.has_star = true;
                        if matches!(column.fields.as_slice(), [_]) {
                            projection.wildcard = self.wildcard_relation(sources);
                        }
                    }
                }
                Ast::FuncCall(call) if system_name(&call.funcname) == Some("count") => {
                    projection.names.insert("count".into());
                }
                _ => {}
            }
        }
        projection
    }

    fn wildcard_relation(&self, sources: &[Node]) -> Option<Relation> {
        let [source] = sources else { return None };
        let Ast::RangeVar(relation) = source.node.as_ref()? else {
            return None;
        };
        if relation
            .alias
            .as_ref()
            .is_some_and(|alias| !alias.colnames.is_empty())
            || (relation.schemaname.is_empty()
                && self
                    .ctes
                    .borrow()
                    .iter()
                    .rev()
                    .any(|scope| scope.contains_key(&relation.relname)))
        {
            return None;
        }
        self.check_relation(relation, false)?;
        Some(Relation::from_range(relation))
    }
}

fn select_targets(mut query: &ast::SelectStmt) -> &[Node] {
    while let Some(left) = query.larg.as_deref() {
        query = left;
    }
    &query.target_list
}

fn returning_targets(clause: Option<&ast::ReturningClause>) -> &[Node] {
    clause.map_or(&[], |clause| clause.exprs.as_slice())
}

// Walk optional children, lists of children, and typed child messages.
// An unmatched AST variant is rejected by Policy::node.
macro_rules! walk {
    ($policy:ident, $depth:ident, $value:ident; $($method:ident: $($field:ident),+);+ $(;)?) => {{
        $($( $policy.$method(&$value.$field, $depth + 1)?; )+)+
    }};
}

impl Policy {
    fn statement(&self, node: &Node, depth: usize) -> Option<()> {
        match node.node.as_ref()? {
            Ast::SelectStmt(value) if value.values_lists.is_empty() => {}
            Ast::InsertStmt(_) | Ast::UpdateStmt(_) | Ast::DeleteStmt(_) => {}
            Ast::ExplainStmt(_) | Ast::VariableShowStmt(_) if self.admin && depth == 0 => {}
            _ => return None,
        }
        self.node(node, depth)
    }

    fn node(&self, node: &Node, depth: usize) -> Option<()> {
        if depth > MAX_DEPTH {
            return None;
        }
        match node.node.as_ref()? {
            Ast::SelectStmt(value) => self.select(value, depth)?,
            Ast::InsertStmt(value) => self.with(&value.with_clause, depth + 1, || {
                walk!(self, depth, value; relation: relation; nodes: cols; child: select_stmt;
                    returning: returning_clause);
                if let Some(conflict) = value.on_conflict_clause.as_ref() {
                    self.columns
                        .borrow_mut()
                        .relation("excluded", value.relation.as_ref()?);
                    walk!(self, depth, conflict; nodes: target_list; child: where_clause);
                    if let Some(infer) = conflict.infer.as_ref() {
                        walk!(self, depth, infer; nodes: index_elems; child: where_clause);
                    }
                }
                Some(())
            })?,
            Ast::UpdateStmt(value) => self.with(&value.with_clause, depth + 1, || {
                self.require_where(&value.where_clause)?;
                walk!(self, depth, value; relation: relation; nodes: target_list, from_clause;
                    child: where_clause; returning: returning_clause);
                Some(())
            })?,
            Ast::DeleteStmt(value) => self.with(&value.with_clause, depth + 1, || {
                self.require_where(&value.where_clause)?;
                walk!(self, depth, value; relation: relation; nodes: using_clause;
                    child: where_clause; returning: returning_clause);
                Some(())
            })?,
            Ast::ExplainStmt(value) if self.admin && depth == 0 => {
                for option in &value.options {
                    let Ast::DefElem(option) = option.node.as_ref()? else {
                        return None;
                    };
                    if !option.defnamespace.is_empty()
                        || !matches!(option.defname.as_str(), "verbose" | "costs" | "format")
                    {
                        return None;
                    }
                    walk!(self, depth, option; child: arg);
                }
                self.statement(value.query.as_deref()?, depth + 1)?;
            }
            Ast::VariableShowStmt(value) if self.admin && depth == 0 => {
                if !matches!(
                    value.name.as_str(),
                    "application_name"
                        | "client_encoding"
                        | "datestyle"
                        | "search_path"
                        | "server_encoding"
                        | "server_version"
                        | "server_version_num"
                        | "standard_conforming_strings"
                        | "statement_timeout"
                        | "timezone"
                        | "transaction_isolation"
                        | "transaction_read_only"
                ) {
                    return None;
                }
            }
            Ast::CommonTableExpr(value) => {
                if value.search_clause.is_some() || value.cycle_clause.is_some() {
                    return None;
                }
                walk!(self, depth, value; nodes: aliascolnames, ctecolnames, ctecoltypes,
                    ctecoltypmods, ctecolcollations; child: ctequery);
            }
            Ast::FuncCall(value) => {
                self.function(system_name(&value.funcname)?)?;
                walk!(self, depth, value; nodes: args, agg_order; child: agg_filter;
                    window: over);
            }
            Ast::AExpr(value) => {
                operator(&value.name)?;
                walk!(self, depth, value; child: lexpr, rexpr);
            }
            Ast::SubLink(value) => {
                if !value.oper_name.is_empty() {
                    operator(&value.oper_name)?;
                }
                walk!(self, depth, value; child: xpr, testexpr, subselect);
            }
            Ast::TypeCast(value) => {
                self.type_name(value.type_name.as_ref()?, depth + 1)?;
                walk!(self, depth, value; child: arg);
            }
            Ast::SortBy(value) => {
                if !value.use_op.is_empty() {
                    operator(&value.use_op)?;
                }
                walk!(self, depth, value; child: node);
            }
            Ast::IndexElem(value) => {
                if !value.collation.is_empty()
                    || !value.opclass.is_empty()
                    || !value.opclassopts.is_empty()
                {
                    return None;
                }
                walk!(self, depth, value; child: expr);
            }
            Ast::RangeVar(value) => self.range_var(value, depth)?,
            Ast::RangeSubselect(value) => {
                if let Some(alias) = value.alias.as_ref() {
                    let projection =
                        self.projected_columns(value.subquery.as_deref(), &alias.colnames);
                    self.columns
                        .borrow_mut()
                        .add(&alias.aliasname, Source::Projection(projection));
                }
                walk!(self, depth, value; child: subquery; alias: alias);
            }
            Ast::RangeFunction(value) => {
                if !value.coldeflist.is_empty() {
                    return None;
                }
                for entry in &value.functions {
                    let Ast::List(entry) = entry.node.as_ref()? else {
                        return None;
                    };
                    let [function, columns] = entry.items.as_slice() else {
                        return None;
                    };
                    if columns.node.is_some() {
                        return None;
                    }
                    if value.alias.is_none() {
                        let mut bindings = self.columns.borrow_mut();
                        if let Some(Ast::FuncCall(call)) = function.node.as_ref() {
                            bindings.add(
                                string(call.funcname.last()?)?,
                                Source::Projection(Projection::default()),
                            );
                        } else {
                            bindings.opaque = true;
                        }
                    }
                    self.node(function, depth + 1)?;
                }
                self.source_alias(value.alias.as_ref(), &[]);
                walk!(self, depth, value; alias: alias);
            }
            Ast::JoinExpr(value) => {
                self.source_alias(value.alias.as_ref(), &[]);
                self.source_alias(value.join_using_alias.as_ref(), &value.using_clause);
                walk!(self, depth, value; child: larg, rarg, quals; nodes: using_clause;
                    alias: alias, join_using_alias);
            }
            Ast::WindowDef(value) => {
                walk!(self, depth, value; nodes: partition_clause, order_clause;
                    child: start_offset, end_offset);
            }
            Ast::List(value) => walk!(self, depth, value; nodes: items),
            Ast::ResTarget(value) => walk!(self, depth, value; child: val; nodes: indirection),
            Ast::MultiAssignRef(value) => walk!(self, depth, value; child: source),
            Ast::ColumnRef(value) => match value.fields.as_slice() {
                [field] if string(field).is_some() || matches!(field.node, Some(Ast::AStar(_))) => {
                }
                [qualifier, field] | [_, qualifier, field] => {
                    let qualifier = string(qualifier)?;
                    let schema = if value.fields.len() == 3 {
                        string(&value.fields[0])?
                    } else {
                        ""
                    };
                    if let Some(column) = string(field) {
                        let mut columns = self.columns.borrow_mut();
                        columns
                            .referenced
                            .insert((schema.into(), qualifier.into(), column.into()));
                        if columns.referenced.len() > MAX_COLUMN_CHECKS {
                            return None;
                        }
                    } else if !schema.is_empty() || !matches!(field.node, Some(Ast::AStar(_))) {
                        return None;
                    }
                }
                _ => {
                    let parts = value
                        .fields
                        .iter()
                        .filter_map(string)
                        .map(|part| format!("{part:?}"))
                        .collect::<Vec<_>>()
                        .join(".");
                    self.columns.borrow_mut().refusal = Some(format!(
                        "Cannot prove {parts}. Use a table alias and a column name."
                    ));
                    return None;
                }
            },
            Ast::AIndices(value) => walk!(self, depth, value; child: lidx, uidx),
            Ast::AIndirection(value) => {
                if !value
                    .indirection
                    .iter()
                    .all(|part| matches!(part.node, Some(Ast::AIndices(_) | Ast::AStar(_))))
                {
                    let fields = value
                        .indirection
                        .iter()
                        .filter_map(string)
                        .map(|field| format!("{field:?}"))
                        .collect::<Vec<_>>()
                        .join(".");
                    self.columns.borrow_mut().refusal = Some(format!(
                        "Cannot prove composite field {fields}. Use a table alias and a bare column name."
                    ));
                    return None;
                }
                walk!(self, depth, value; child: arg; nodes: indirection);
            }
            Ast::AArrayExpr(value) => walk!(self, depth, value; nodes: elements),
            Ast::RowExpr(value) => walk!(self, depth, value; child: xpr; nodes: args, colnames),
            Ast::BoolExpr(value) => walk!(self, depth, value; child: xpr; nodes: args),
            Ast::BooleanTest(value) => walk!(self, depth, value; child: xpr, arg),
            Ast::NullTest(value) => walk!(self, depth, value; child: xpr, arg),
            Ast::CoalesceExpr(value) => walk!(self, depth, value; child: xpr; nodes: args),
            Ast::MinMaxExpr(value) => walk!(self, depth, value; child: xpr; nodes: args),
            Ast::CaseExpr(value) => {
                walk!(self, depth, value; child: xpr, arg, defresult; nodes: args)
            }
            Ast::CaseWhen(value) => walk!(self, depth, value; child: xpr, expr, result),
            Ast::NamedArgExpr(value) => walk!(self, depth, value; child: xpr, arg),
            Ast::GroupingSet(value) => walk!(self, depth, value; nodes: content),
            Ast::LockingClause(value) => {
                for node in &value.locked_rels {
                    let Ast::RangeVar(relation) = node.node.as_ref()? else {
                        return None;
                    };
                    self.check_relation(relation, false)?;
                }
            }
            Ast::SqlvalueFunction(value) => walk!(self, depth, value; child: xpr),
            Ast::SetToDefault(value) => walk!(self, depth, value; child: xpr),
            Ast::GroupingFunc(value) => walk!(self, depth, value; child: xpr; nodes: args, refs),
            Ast::String(_)
            | Ast::Integer(_)
            | Ast::Float(_)
            | Ast::Boolean(_)
            | Ast::BitString(_)
            | Ast::AConst(_)
            | Ast::AStar(_)
            | Ast::ParamRef(_)
            | Ast::ReturningOption(_) => {}
            _ => return None,
        }
        Some(())
    }

    fn select(&self, value: &ast::SelectStmt, depth: usize) -> Option<()> {
        if depth > MAX_DEPTH || value.into_clause.is_some() {
            return None;
        }
        self.with(&value.with_clause, depth + 1, || {
            self.select_body(value, depth)
        })
    }

    fn select_body(&self, value: &ast::SelectStmt, depth: usize) -> Option<()> {
        // PostgreSQL lowers TABLE to SELECT with an implicit target at location -1.
        if let [target] = value.target_list.as_slice()
            && matches!(target.node.as_ref(), Some(Ast::ResTarget(target)) if target.location == -1)
        {
            return None;
        }
        for item in &value.distinct_clause {
            // Plain DISTINCT is represented by a null placeholder.
            if item.node.is_some() {
                self.node(item, depth + 1)?;
            }
        }
        walk!(self, depth, value; nodes: target_list, from_clause, group_clause, window_clause,
            values_lists, sort_clause, locking_clause;
            child: where_clause, having_clause, limit_offset, limit_count);
        for arm in [&value.larg, &value.rarg].into_iter().flatten() {
            self.select(arm, depth + 1)?;
        }
        Some(())
    }

    fn require_where(&self, clause: &Option<Box<Node>>) -> Option<()> {
        (self.allow_all || clause.is_some()).then_some(())
    }

    fn child(&self, node: &Option<Box<Node>>, depth: usize) -> Option<()> {
        if let Some(node) = node {
            self.node(node, depth)?;
        }
        Some(())
    }

    fn nodes(&self, nodes: &[Node], depth: usize) -> Option<()> {
        for node in nodes {
            self.node(node, depth)?;
        }
        Some(())
    }

    fn alias(&self, alias: &Option<ast::Alias>, depth: usize) -> Option<()> {
        if let Some(alias) = alias {
            self.nodes(&alias.colnames, depth)?;
        }
        Some(())
    }

    fn range_var(&self, relation: &ast::RangeVar, depth: usize) -> Option<()> {
        self.bind_relation(relation, depth, false)
    }

    fn bind_relation(&self, relation: &ast::RangeVar, depth: usize, write: bool) -> Option<()> {
        self.check_relation(relation, write)?;
        self.columns
            .borrow_mut()
            .relation_names
            .insert(relation.relname.clone());
        let ctes = self.ctes.borrow();
        let cte = (!write && relation.schemaname.is_empty())
            .then(|| {
                ctes.iter()
                    .rev()
                    .find_map(|scope| scope.get(&relation.relname))
            })
            .flatten();
        match relation.alias.as_ref() {
            Some(alias) if !alias.colnames.is_empty() => self.source_alias(Some(alias), &[]),
            alias => {
                let name = alias.map_or(relation.relname.as_str(), |alias| &alias.aliasname);
                let mut columns = self.columns.borrow_mut();
                if let Some(fields) = cte {
                    columns.add(name, Source::Projection(fields.clone()));
                } else {
                    columns.relation(name, relation);
                }
            }
        }
        self.alias(&relation.alias, depth)
    }

    fn relation(&self, relation: &Option<ast::RangeVar>, depth: usize) -> Option<()> {
        self.bind_relation(relation.as_ref()?, depth, true)
    }

    fn check_relation(&self, relation: &ast::RangeVar, write: bool) -> Option<()> {
        // Only the job runtime and its operator commands may change queue
        // ownership or read persisted arguments and caller identities.
        if matches!(
            relation.relname.as_str(),
            "vector2_jobs" | "vector2_job_schedules" | "vector2_job_payloads"
        ) {
            return None;
        }
        (relation.catalogname.is_empty() && ((!write && self.admin) || !system_relation(relation)))
            .then_some(())
    }

    fn source_alias(&self, alias: Option<&ast::Alias>, otherwise: &[Node]) {
        if let Some(alias) = alias {
            let columns = if alias.colnames.is_empty() {
                otherwise
            } else {
                &alias.colnames
            };
            self.columns.borrow_mut().add(
                &alias.aliasname,
                Source::Projection(Projection {
                    names: projection_aliases(columns),
                    ..Projection::default()
                }),
            );
        }
    }

    fn returning(&self, value: &Option<ast::ReturningClause>, depth: usize) -> Option<()> {
        if let Some(value) = value {
            let mut columns = self.columns.borrow_mut();
            columns.add("old", Source::Projection(Projection::default()));
            columns.add("new", Source::Projection(Projection::default()));
            columns.opaque |= !value.options.is_empty();
            drop(columns);
            self.nodes(&value.options, depth)?;
            self.nodes(&value.exprs, depth)?;
        }
        Some(())
    }

    fn with(
        &self,
        value: &Option<ast::WithClause>,
        depth: usize,
        body: impl FnOnce() -> Option<()>,
    ) -> Option<()> {
        let Some(value) = value else {
            return body();
        };
        self.ctes.borrow_mut().push(BTreeMap::new());
        let checked = (|| {
            if value.recursive {
                // All recursive names are visible throughout the WITH clause,
                // even when a later definition's output is not known yet.
                for cte in &value.ctes {
                    let Ast::CommonTableExpr(cte) = cte.node.as_ref()? else {
                        return None;
                    };
                    self.columns
                        .borrow_mut()
                        .recursive_ctes
                        .insert(cte.ctename.clone());
                    self.ctes
                        .borrow_mut()
                        .last_mut()?
                        .insert(cte.ctename.clone(), Projection::default());
                }
                for cte in &value.ctes {
                    self.bind_cte(cte)?;
                }
            }
            for cte in &value.ctes {
                self.node(cte, depth)?;
                if !value.recursive {
                    self.bind_cte(cte)?;
                }
            }
            body()
        })();
        self.ctes.borrow_mut().pop();
        checked
    }

    fn bind_cte(&self, node: &Node) -> Option<()> {
        let Ast::CommonTableExpr(cte) = node.node.as_ref()? else {
            return None;
        };
        let outputs = self.projected_columns(cte.ctequery.as_deref(), &cte.aliascolnames);
        self.columns
            .borrow_mut()
            .relation_names
            .insert(cte.ctename.clone());
        self.ctes
            .borrow_mut()
            .last_mut()?
            .insert(cte.ctename.clone(), outputs);
        Some(())
    }

    fn window(&self, window: &Option<Box<ast::WindowDef>>, depth: usize) -> Option<()> {
        if let Some(window) = window {
            self.nodes(&window.partition_clause, depth)?;
            self.nodes(&window.order_clause, depth)?;
            self.child(&window.start_offset, depth)?;
            self.child(&window.end_offset, depth)?;
        }
        Some(())
    }

    fn type_name(&self, value: &ast::TypeName, depth: usize) -> Option<()> {
        if value.pct_type
            || value.setof
            || !matches!(
                system_name(&value.names)?,
                "text"
                    | "varchar"
                    | "bpchar"
                    | "bool"
                    | "int2"
                    | "int4"
                    | "int8"
                    | "smallint"
                    | "integer"
                    | "bigint"
                    | "float4"
                    | "float8"
                    | "numeric"
                    | "decimal"
                    | "uuid"
                    | "json"
                    | "jsonb"
                    | "bytea"
                    | "date"
                    | "time"
                    | "timetz"
                    | "timestamp"
                    | "timestamptz"
                    | "interval"
                    | "inet"
                    | "cidr"
                    | "bit"
                    | "varbit"
                    | "geography"
                    | "geometry"
            )
        {
            return None;
        }
        self.nodes(&value.typmods, depth)?;
        self.nodes(&value.array_bounds, depth)
    }

    fn function(&self, name: &str) -> Option<()> {
        let allowed = matches!(
            name,
            "abs"
                | "array_agg"
                | "array_append"
                | "array_length"
                | "array_position"
                | "avg"
                | "btrim"
                | "cardinality"
                | "ceil"
                | "ceiling"
                | "char_length"
                | "concat"
                | "concat_ws"
                | "count"
                | "date_part"
                | "date_trunc"
                | "dense_rank"
                | "extract"
                | "first_value"
                | "floor"
                | "format"
                | "generate_series"
                | "json_agg"
                | "json_build_array"
                | "json_build_object"
                | "json_object_agg"
                | "jsonb_agg"
                | "jsonb_array_elements"
                | "jsonb_array_length"
                | "jsonb_build_array"
                | "jsonb_build_object"
                | "jsonb_extract_path"
                | "jsonb_extract_path_text"
                | "jsonb_object_agg"
                | "jsonb_typeof"
                | "lag"
                | "last_value"
                | "lead"
                | "left"
                | "length"
                | "like_escape"
                | "lower"
                | "ltrim"
                | "max"
                | "min"
                | "mod"
                | "now"
                | "nullif"
                | "octet_length"
                | "overlay"
                | "pg_is_in_recovery"
                | "position"
                | "power"
                | "rank"
                | "regexp_match"
                | "regexp_replace"
                | "replace"
                | "right"
                | "round"
                | "row_number"
                | "rtrim"
                | "split_part"
                | "sqrt"
                | "st_asgeojson"
                | "st_dwithin"
                | "st_geogfromtext"
                | "st_geomfromewkt"
                | "st_intersects"
                | "st_makeenvelope"
                | "string_agg"
                | "substr"
                | "substring"
                | "sum"
                | "timezone"
                | "to_char"
                | "to_date"
                | "to_json"
                | "to_jsonb"
                | "to_timestamp"
                | "translate"
                | "trim"
                | "trunc"
                | "unnest"
                | "upper"
        ) || (self.admin
            && matches!(
                name,
                "clock_timestamp"
                    | "current_database"
                    | "current_schema"
                    | "current_schemas"
                    | "pg_column_size"
                    | "pg_database_size"
                    | "pg_relation_size"
                    | "pg_size_pretty"
                    | "pg_table_size"
                    | "pg_total_relation_size"
                    | "version"
            ));
        allowed.then_some(())
    }
}

fn system_relation(relation: &ast::RangeVar) -> bool {
    let schema = relation.schemaname.to_ascii_lowercase();
    matches!(
        schema.as_str(),
        "pg_catalog" | "information_schema" | "pg_toast"
    ) || schema.starts_with("pg_toast_temp_")
        || (schema.is_empty() && relation.relname.to_ascii_lowercase().starts_with("pg_"))
}

fn system_name(parts: &[Node]) -> Option<&str> {
    let part = |node: &Node| matches!(node.node.as_ref(), Some(Ast::String(_)));
    let name = match parts {
        [name] if part(name) => name,
        [schema, name] if matches!(schema.node.as_ref(), Some(Ast::String(s)) if s.sval == "pg_catalog") => {
            name
        }
        _ => return None,
    };
    match name.node.as_ref()? {
        Ast::String(name) => Some(&name.sval),
        _ => None,
    }
}

fn operator(parts: &[Node]) -> Option<()> {
    matches!(
        system_name(parts)?,
        "=" | "<>"
            | "!="
            | "<"
            | ">"
            | "<="
            | ">="
            | "+"
            | "-"
            | "*"
            | "/"
            | "%"
            | "^"
            | "||"
            | "&"
            | "|"
            | "#"
            | "<<"
            | ">>"
            | "~"
            | "!~"
            | "~*"
            | "!~*"
            | "~~"
            | "!~~"
            | "~~*"
            | "!~~*"
            | "->"
            | "->>"
            | "#>"
            | "#>>"
            | "#-"
            | "@>"
            | "<@"
            | "&&"
            | "?"
            | "?|"
            | "?&"
            | "BETWEEN"
            | "NOT BETWEEN"
            | "BETWEEN SYMMETRIC"
            | "NOT BETWEEN SYMMETRIC"
    )
    .then_some(())
}

#[cfg(test)]
mod tests {
    use super::check_sql;

    #[test]
    fn qualified_proofs_are_embedded_in_supported_statements() {
        for sql in [
            "SELECT public.notes.id FROM public.notes",
            "/* report */ SELECT n.id FROM notes n FOR UPDATE OF n",
            "WITH /* note */ c AS (SELECT * FROM notes) SELECT c.id FROM c",
            "WITH RECURSIVE vector_column_proof_0 AS (SELECT * FROM notes)
                SELECT c.id FROM vector_column_proof_0 c",
            "EXPLAIN (FORMAT JSON) SELECT n.id FROM notes n",
            "INSERT INTO notes AS n VALUES (1) RETURNING n.id",
            "UPDATE notes AS n SET id = 1 WHERE n.id = 2",
            "DELETE FROM notes AS n WHERE n.id = 2",
        ] {
            let guarded = check_sql(sql, false, true).expect(sql);
            assert!(guarded.checks.is_empty(), "{sql}");
            let rewritten = guarded.rewritten.expect(sql);
            assert!(pg_query::parse(&rewritten, 0).is_ok(), "{rewritten}");
        }
        let sql = "(WITH x AS (SELECT * FROM notes) SELECT x.id FROM x)";
        let guarded = check_sql(sql, false, false).expect(sql);
        assert!(guarded.rewritten.is_none());
        assert_eq!(guarded.checks.len(), 1);
    }

    #[test]
    fn ordinary_statements() {
        for sql in [
            "SELECT DISTINCT name FROM things WHERE id BETWEEN $1 AND $2",
            "SELECT * FROM notes WHERE body LIKE $1 ESCAPE '!'",
            "SELECT pg_catalog.lower(name), length(name) FROM things WHERE id = $1; -- done",
            "SELECT E'sanitized\\n', $$;(ignored)$$, 'two''quotes' /* ignored ; */",
            "SELECT id::bigint, payload->>'name' FROM things",
            "SELECT (ARRAY[1,2])[1]",
            "SELECT * FROM unnest(ARRAY[1,2])",
            "WITH x AS (SELECT 1) SELECT * FROM x UNION SELECT 2",
            "INSERT INTO things (id, name) VALUES ($1, $2) ON CONFLICT (id) DO UPDATE SET name = excluded.name RETURNING id",
            "UPDATE things SET name = $1 WHERE id IN (SELECT id FROM existing) RETURNING id",
            "DELETE FROM things USING other WHERE other.id = things.id",
        ] {
            assert!(check_sql(sql, false, false).is_ok(), "{sql}");
        }
        assert!(check_sql("DELETE FROM things", true, false).is_ok());
    }

    #[test]
    fn prohibited_syntax_in_all_modes() {
        for sql in [
            "",
            "-- comment",
            "SELECT 1;;",
            "; SELECT 1",
            "SELECT 1; SELECT 2",
            "SELECT 1 INTO things",
            "TABLE things",
            "WITH x AS (SELECT 1) TABLE x",
            "VALUES (1)",
            "CREATE TABLE things (id int)",
            "UPDATE things SET id = 1",
            "WITH x AS (DELETE FROM things RETURNING id) SELECT * FROM x WHERE id = 1",
            "WITH x AS (SELECT 1) UPDATE things SET id = (SELECT * FROM x WHERE true)",
            "SELECT true OR pg_catalog.pg_sleep(0) IS NULL",
            "SELECT CASE WHEN true THEN 1 ELSE pg_backend_pid() END",
            "SELECT 1 ORDER BY (SELECT current_setting('x'))",
            "SELECT sum(id) FILTER (WHERE pg_backend_pid() > 0) FROM things",
            "SELECT count(*) OVER (PARTITION BY pg_backend_pid()) FROM things",
            "INSERT INTO things (id) VALUES (1) RETURNING pg_backend_pid()",
            "SELECT untrusted.lower('x')",
            "SELECT 1 OPERATOR(untrusted.+) 2",
            "SELECT 'x'::untrusted.text",
            "SELECT 'ambiguous\\ordinary literal'",
            "EXPLAIN ANALYZE SELECT 1",
            "EXPLAIN SELECT * INTO things FROM other",
        ] {
            for admin in [false, true] {
                assert!(
                    check_sql(sql, false, admin).is_err(),
                    "{sql}, admin={admin}"
                );
            }
        }
    }

    #[test]
    fn admin_permissions_and_limits() {
        for sql in [
            "SHOW server_version",
            "EXPLAIN (FORMAT JSON) SELECT 1",
            "SELECT version()",
        ] {
            assert!(check_sql(sql, false, false).is_err(), "{sql}");
            assert!(check_sql(sql, false, true).is_ok(), "{sql}");
        }
        assert!(check_sql("SHOW ALL", false, true).is_err());
        assert!(
            check_sql(
                &format!("SELECT {}1{}", "(".repeat(30), ")".repeat(30)),
                false,
                false
            )
            .is_err()
        );
        assert!(
            check_sql(
                &format!("SELECT '{}'", "x".repeat(super::MAX_BYTES)),
                false,
                false
            )
            .is_err()
        );
        assert!(
            check_sql(
                &format!("SELECT {}1", "1,".repeat(super::MAX_TOKENS)),
                false,
                false
            )
            .is_err()
        );
    }
}
