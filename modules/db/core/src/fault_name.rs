//! Names a database fault for the client: a missing row, a missing link, a taken
//! value. The database text goes to the log of the host first, so the client
//! never sees a constraint name or a database message. The fields that a fault is
//! about go with it, never the tenant.

use std::time::Instant;

use v2_sdk::Level;

use crate::db::Db;
use crate::driver::{Driver, Fault};
use crate::failure::Failure;
use crate::model::{FieldId, Model, ModelId};
use crate::mark;
use crate::names::constraint;
use crate::op::Op;
use crate::plan::Refusal;
use crate::retry::Pause;

/// The model that a statement writes or reads, when it names one.
fn model_of(op: &Op) -> Option<ModelId> {
    match op {
        Op::Select { model, .. }
        | Op::Lock { model, .. }
        | Op::Counts { model, .. }
        | Op::Group { model, .. }
        | Op::Page { model, .. }
        | Op::Insert { model, .. }
        | Op::InsertMany { model, .. }
        | Op::Update { model, .. }
        | Op::Take { model, .. }
        | Op::UpdateMany { model, .. }
        | Op::Upsert { model, .. } => Some(*model),
        _ => None,
    }
}

impl<D: Driver, P: Pause> Db<D, P> {
    /// Writes the text to the log of the host as an error, if there is one.
    pub(crate) fn log_text(&self, text: &str) {
        self.log_at(Level::Error, text);
    }

    fn log_at(&self, level: Level, text: &str) {
        if let Some(sink) = &self.log {
            sink(level, text);
        }
    }

    /// The log of a fault. An outage of the database is not one line a request.
    fn log_of(&self, fault: &Fault) {
        if !matches!(fault, Fault::Unavailable(_)) {
            self.log_at(level_of(fault), &format!("{fault:?}"));
        } else if let Some(line) = self.outage.lost(&format!("{fault:?}"), Instant::now()) {
            self.log_text(&line);
        }
    }

    /// The database answered a statement or opened a transaction.
    pub(crate) fn reached(&self) {
        if let Some(line) = self.outage.reached(Instant::now) {
            self.log_text(&line);
        }
    }

    /// A fault that no statement owns (begin, commit): logged, then given back.
    pub(crate) fn log_fault(&self, fault: Fault) -> Failure {
        self.log_of(&fault);
        Failure::Fault(fault)
    }

    /// A fault of one statement: logged, then named when the client can act on it.
    pub(crate) fn named(&self, op: &Op, fault: Fault) -> Failure {
        self.log_of(&fault);
        self.name(op, fault)
    }

    /// The same without the log: for a row that is not there, which is no trouble
    /// of the database.
    pub(crate) fn name(&self, op: &Op, fault: Fault) -> Failure {
        let model = model_of(op).and_then(|id| self.catalog.models.get(usize::from(id.0)));
        match (fault, model) {
            (Fault::Missing { field }, Some(model)) => missing(model, &field),
            (Fault::Missing { .. }, None) => refusal("E_NOT_FOUND", "not found"),
            (Fault::Taken { rule }, Some(model)) => taken(model, &rule),
            (other, _) => mark::of_fault(&self.catalog, op, other),
        }
    }
}

/// A value that is taken, a row that is not there and a row that others still use
/// are answers to what the client sent, not trouble of the database: the client is
/// told, and an app that works as planned has no error in its log. A value that a
/// column refuses is told too, but the types of the app could have caught it.
fn level_of(fault: &Fault) -> Level {
    match fault {
        Fault::Taken { .. } | Fault::Missing { .. } | Fault::InUse { .. } => Level::Info,
        Fault::Column { .. } => Level::Warn,
        _ => Level::Error,
    }
}

/// A row that its key does not find is "<Model> not found"; a link that is not
/// there is "<field> not found". `what` is the name of a field, or of the rule that
/// the database checked. A name that is neither is not shown.
fn missing(model: &Model, what: &str) -> Failure {
    if field_name(model, model.key) == what {
        return refusal("E_NOT_FOUND", &format!("{} not found", model.name));
    }
    let field = model.fields.iter().find(|field| {
        *field.name == *what
            || (field.refers.is_some() && constraint(&model.table, &[field.name.as_ref()], "fkey") == what)
    });
    match field {
        Some(field) => {
            let found = refusal("E_NOT_FOUND", &format!("{} not found", field.name));
            // Only a link: a field that points nowhere else is not the fault of a value.
            let link = field.refers.map(|_| &*field.name);
            mark::with(found, model, link, "not_found")
        }
        None => refusal("E_NOT_FOUND", "a row that this one points to was not found"),
    }
}

/// A value that must be unique is there already: the fields of exactly the rule that
/// the database names, without the tenant. Any other rule gives the short text.
fn taken(model: &Model, rule: &str) -> Failure {
    let key = field_name(model, model.key);
    // PostgreSQL names the rule of a key by the table alone, the others with the field.
    if [constraint(&model.table, &[], "pkey"), constraint(&model.table, &[key], "pkey")].iter().any(|name| name == rule) {
        let found = refusal("E_CONFLICT", &format!("{key} is taken"));
        return mark::with(found, model, [key], "unique");
    }
    let tenant = model.tenant.map(|id| field_name(model, id));
    for unique in &model.unique {
        let mut fields: Vec<&str> = unique.fields.iter().map(|id| field_name(model, *id)).collect();
        let mut columns = fields.clone();
        if let Some(tenant) = tenant.filter(|_| !unique.across_tenants) {
            // As the migration makes the rule: the tenant first, once.
            columns.retain(|name| *name != tenant);
            columns.insert(0, tenant);
        }
        if constraint(&model.table, &columns, "key") == rule {
            fields.retain(|name| Some(*name) != tenant);
            if fields.is_empty() {
                break;
            }
            let found = refusal("E_CONFLICT", &format!("{} is taken", fields.join(", ")));
            return mark::with(found, model, fields, "unique");
        }
    }
    Failure::Fault(Fault::Taken { rule: rule.into() })
}

pub(crate) fn field_name(model: &Model, id: FieldId) -> &str {
    model.fields.get(usize::from(id.0)).map_or("", |field| &field.name)
}

fn refusal(code: &str, message: &str) -> Failure {
    Failure::Refused(Refusal {
        code: code.into(),
        message: message.into(),
    })
}
