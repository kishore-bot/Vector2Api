//! Server errors by number (the MySQL manual's error reference), read as the
//! faults of `v2-db`. The server's text goes to the log only. Names of rules are
//! read from the text: 1062 names the key at the END of the text, after the value
//! of the user, as `for key 'table.name'` (8.0.19+) or `for key 'name'` (MariaDB).
//! The session sets `lc_messages`, so the text is always in English.

use mysql_async::{DriverError, Error};
use v2_db::driver::Fault;

/// The fault of a failed call to the server or the network.
#[must_use]
pub fn from_error(error: &Error) -> Fault {
    match error {
        Error::Server(server) => server_fault(server.code, &server.message),
        // A connection that is gone or out of step. After a COMMIT the result is
        // unknown then, so this is never `Contended`: nothing runs a second time.
        Error::Io(_)
        | Error::Driver(
            DriverError::ConnectionClosed
            | DriverError::PoolDisconnected
            | DriverError::PacketOutOfOrder
            | DriverError::UnexpectedPacket { .. },
        ) => Fault::Unavailable(error.to_string()),
        _ => Fault::Broken(error.to_string()),
    }
}

/// The fault of one server error number and its text.
#[must_use]
pub fn server_fault(code: u16, message: &str) -> Fault {
    match code {
        // A duplicate key: the rule is the index name, or PRIMARY for the key.
        1062 | 1586 => Fault::Taken { rule: key_name(message) },
        // A row that other rows point to: the foreign key is the rule.
        1451 | 1217 => Fault::InUse { rule: constraint_name(message).unwrap_or_default() },
        // A row that a value points to is not there.
        1452 | 1216 => Fault::Missing { field: constraint_name(message).unwrap_or_default() },
        // A deadlock or a lock wait that ended: the whole plan may run again.
        1205 | 1213 => Fault::Contended(message.to_owned()),
        // Interrupted, or past the time limit of the server (MySQL 3024, MariaDB 1969).
        1317 | 1969 | 3024 => Fault::TooSlow,
        // The server is away, full, read-only, shutting down, or ended the connection.
        1040 | 1053 | 1203 | 1226 | 1290 | 1836 | 1927 | 4031 => Fault::Unavailable(message.to_owned()),
        // A wrong sign-in is a setting, not a value of the client.
        1044 | 1045 => Fault::Broken(message.to_owned()),
        // The value does not fit its column (strict mode).
        1048 => column("required", after(message, "Column "), message),
        1364 => column("required", after(message, "Field "), message),
        1264 => column("range", after(message, "for column "), message),
        1406 => column("max_length", after(message, "for column "), message),
        1265 | 1292 | 1366 => column("type", after(message, "for column "), message),
        3819 => column("check", after(message, "Check constraint "), message),
        4025 => column("check", after(message, "CONSTRAINT "), message),
        1690 | 3140 | 3156 => Fault::Form(message.to_owned()),
        _ => Fault::Broken(format!("{code}: {message}")),
    }
}

/// The quoted name that follows the LAST `before`: the value of the client stands
/// earlier in the text, so it cannot put a name here. MariaDB writes
/// `` `database`.`table`.`column` `` in some texts: the last part counts.
fn after<'a>(message: &'a str, before: &str) -> Option<&'a str> {
    let (_, mut rest) = message.rsplit_once(before)?;
    loop {
        let quote = rest.chars().next().filter(|c| matches!(c, '\'' | '`' | '"'))?;
        let (name, left) = rest.get(1..)?.split_once(quote)?;
        match left.strip_prefix('.') {
            Some(next) => rest = next,
            // A name without a database: `'t.column'` keeps its last part.
            None => return name.rsplit('.').next().filter(|name| !name.is_empty()),
        }
    }
}

fn column(rule: &'static str, name: Option<&str>, message: &str) -> Fault {
    Fault::Column { rule, name: name.unwrap_or_default().into(), text: message.into() }
}

/// The name of the key that the text names: the part after its table, if there is one.
#[must_use]
pub fn key_name(message: &str) -> String {
    let Some((_, rest)) = message.rsplit_once("for key '") else {
        return String::new();
    };
    let name = rest.strip_suffix('\'').unwrap_or(rest);
    name.rsplit('.').next().unwrap_or("").to_owned()
}

/// The name of the foreign key that the text names after `CONSTRAINT`. It is in
/// backticks, or in double quotes: our sessions run with ANSI_QUOTES.
#[must_use]
pub fn constraint_name(message: &str) -> Option<String> {
    let (_, rest) = message.split_once("CONSTRAINT ")?;
    let quote = rest.chars().next().filter(|c| matches!(c, '`' | '"'))?;
    let (name, _) = rest.get(1..)?.split_once(quote)?;
    Some(name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_duplicate_names_the_key_after_the_value() {
        let text = "Duplicate entry 'x for key tasks.PRIMARY' for key 'tasks.PRIMARY'";
        assert_eq!(key_name(text), "PRIMARY");
        let text = "Duplicate entry 'a' for key 'tasks.tasks_tenant_title_key'";
        assert_eq!(key_name(text), "tasks_tenant_title_key");
        // MariaDB names the key without the table.
        assert_eq!(key_name("Duplicate entry 'a' for key 'tasks_key'"), "tasks_key");
    }

    #[test]
    fn a_foreign_key_names_its_constraint() {
        let text = "Cannot add or update a child row: a foreign key constraint fails (`app`.`tasks`, CONSTRAINT `tasks_owner_fkey` FOREIGN KEY (`owner`) REFERENCES `owners` (`id`))";
        assert_eq!(constraint_name(text).as_deref(), Some("tasks_owner_fkey"));
        let text = r#"a foreign key constraint fails ("app"."tasks", CONSTRAINT "tasks_owner_fkey" FOREIGN KEY ("owner") REFERENCES "owners" ("id"))"#;
        assert_eq!(constraint_name(text).as_deref(), Some("tasks_owner_fkey"));
        assert_eq!(constraint_name("no name here"), None);
    }

    #[test]
    fn a_column_is_named_from_the_end_of_the_text() {
        let found = |code, text: &str| match server_fault(code, text) {
            Fault::Column { rule, name, .. } => format!("{rule} {name}"),
            other => format!("{other:?}"),
        };
        assert_eq!(found(1048, "Column 'title' cannot be null"), "required title");
        assert_eq!(found(1364, "Field 'title' doesn't have a default value"), "required title");
        assert_eq!(found(1406, "Data too long for column 'title' at row 1"), "max_length title");
        assert_eq!(found(1264, "Out of range value for column 'n' at row 2"), "range n");
        // The value of the client names another column: the last name counts.
        let text = "Incorrect integer value: ' for column 'secret' for column `app`.`t`.`n` at row 1";
        assert_eq!(found(1366, text), "type n");
        assert_eq!(found(3819, "Check constraint 't_n_check' is violated."), "check t_n_check");
        assert_eq!(found(4025, "CONSTRAINT `t_n_check` failed for `app`.`t`"), "check t_n_check");
    }

    #[test]
    fn the_numbers_give_the_faults_of_the_core() {
        assert!(matches!(server_fault(1062, "Duplicate entry 'a' for key 'k'"), Fault::Taken { .. }));
        assert!(matches!(server_fault(1452, "CONSTRAINT `f` FOREIGN"), Fault::Missing { .. }));
        assert!(matches!(server_fault(1451, "CONSTRAINT `f` FOREIGN"), Fault::InUse { .. }));
        assert!(matches!(server_fault(1213, "deadlock"), Fault::Contended(_)));
        assert!(matches!(server_fault(1927, "killed"), Fault::Unavailable(_)));
        assert!(matches!(server_fault(1690, "out of range"), Fault::Form(_)));
        assert!(matches!(server_fault(1054, "unknown column"), Fault::Broken(_)));
    }
}
