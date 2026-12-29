//! Errors of the server, by their code. The text of the server goes to the log
//! only; the client gets the class of the fault and a safe message.

use neo4rs::Error;
use v2_db::driver::Fault;

use crate::cypher::prepare::Rules;

/// The fault of a failed call. `rules` name a broken unique rule.
pub(crate) fn fault(error: &Error, rules: &Rules) -> Fault {
    match error {
        Error::Neo4j(failure) => server(failure.code(), failure.message(), rules),
        // No answer from the server: the connection is gone or was never made.
        other => Fault::Unavailable(other.to_string()),
    }
}

/// The fault of a status code of the server.
pub(crate) fn server(code: &str, message: &str, rules: &Rules) -> Fault {
    let text = || format!("{code}: {message}");
    match code {
        "Neo.ClientError.Schema.ConstraintValidationFailed" => {
            if message.contains("still has relationships") {
                Fault::InUse { rule: text() }
            } else {
                Fault::Taken { rule: taken(message, rules) }
            }
        }
        // A node that another transaction removed while its lock was waited for.
        "Neo.ClientError.Statement.EntityNotFound" => Fault::Contended(text()),
        "Neo.ClientError.Transaction.TransactionTimedOut"
        | "Neo.ClientError.Transaction.TransactionTimedOutClientConfiguration"
        | "Neo.ClientError.Transaction.LockClientStopped" => Fault::TooSlow,
        "Neo.ClientError.Statement.ArithmeticError"
        | "Neo.ClientError.Statement.ArgumentError"
        | "Neo.ClientError.Statement.TypeError" => Fault::Form(text()),
        _ if code.starts_with("Neo.TransientError.Transaction.") => Fault::Contended(text()),
        _ if code.starts_with("Neo.TransientError.")
            || code.starts_with("Neo.ClientError.Cluster.")
            || code.starts_with("Neo.ClientError.Security.")
            || code.starts_with("Neo.ClientError.Database.")
            || code == "Neo.ClientError.Transaction.Terminated"
            || code == "Neo.ClientError.General.ForbiddenOnReadOnlyDatabase" =>
        {
            Fault::Unavailable(text())
        }
        _ => Fault::Broken(text()),
    }
}

/// The name of the broken unique rule. The server names the label and the
/// properties (``label `L` and property `p` = 'x'``), never the rule, so the
/// properties are matched with the rules of the written model. Values are
/// skipped, so a value of the user cannot stand for a property.
fn taken(message: &str, rules: &Rules) -> String {
    let label = message
        .split_once("label `")
        .and_then(|(_, rest)| rest.split_once('`'))
        .map_or("", |(label, _)| label);
    let mut properties = Vec::new();
    let mut chars = message.char_indices();
    while let Some((at, c)) = chars.next() {
        match c {
            '\'' => {
                while let Some((_, c)) = chars.next() {
                    match c {
                        '\\' => {
                            chars.next();
                        }
                        '\'' => break,
                        _ => {}
                    }
                }
            }
            '`' => {
                let Some(end) = message[at + 1..].find('`') else { break };
                let (name, after) = (&message[at + 1..at + 1 + end], &message[at + end + 2..]);
                if after.trim_start().starts_with('=') {
                    properties.push(name);
                }
                // Past the name and its closing quote.
                chars.find(|(index, _)| *index == at + 1 + end);
            }
            _ => {}
        }
    }
    properties.sort_unstable();
    let found = rules
        .unique
        .iter()
        .find(|(columns, _)| columns.iter().map(|column| &**column).eq(properties.iter().copied()));
    match found {
        Some((_, name)) if *label == *rules.table => name.clone(),
        _ => format!("{label}_unknown"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules() -> Rules {
        Rules {
            table: "users".into(),
            unique: vec![
                (vec!["id".into()], "users_id_pkey".into()),
                (vec!["name".into(), "tenant".into()], "users_tenant_name_key".into()),
            ],
        }
    }

    #[test]
    fn the_properties_of_the_message_name_the_rule() {
        let message = "Node(4) already exists with label `users` and properties `tenant` = 'a', `name` = 'x'";
        assert_eq!(taken(message, &rules()), "users_tenant_name_key");
        let message = "Node(4) already exists with label `users` and property `id` = 7";
        assert_eq!(taken(message, &rules()), "users_id_pkey");
    }

    #[test]
    fn a_value_cannot_stand_for_a_property() {
        let message = "Node(4) already exists with label `users` and properties `tenant` = 'a', \
                       `name` = 'x\\' `id` = 1'";
        assert_eq!(taken(message, &rules()), "users_tenant_name_key");
    }

    #[test]
    fn transient_errors_may_run_again() {
        let fault = server("Neo.TransientError.Transaction.DeadlockDetected", "", &Rules::default());
        assert!(matches!(fault, Fault::Contended(_)));
        let fault = server("Neo.TransientError.General.DatabaseUnavailable", "", &Rules::default());
        assert!(matches!(fault, Fault::Unavailable(_)));
    }
}
