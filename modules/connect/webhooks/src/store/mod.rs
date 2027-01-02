//! The tables of the module and its functions.

pub(crate) mod endpoints;
pub(crate) mod inbox;
pub(crate) mod outbox;
pub(crate) mod tables;

use v2_db_use::Function;

pub(crate) fn functions() -> Vec<Function> {
    let mut all = endpoints::functions();
    all.extend(outbox::functions());
    all.extend(inbox::functions());
    all.extend(crate::person::functions());
    all
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_tables_and_functions_pass_the_checks_of_the_database_module() {
        let made = v2_db_use::Schema::new("webhooks", &super::tables::tables(), &super::functions());
        assert!(made.is_ok(), "{:?}", made.err());
    }
}
