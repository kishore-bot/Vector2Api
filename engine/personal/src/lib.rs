//! The field names that usually hold something of a person. One list: the module
//! `db` warns by it at the start, and `vector2 check`, which opens no module.

const LOOKS: [&str; 24] = [
    "user", "user_id", "owner", "owner_id", "author", "author_id", "created_by", "updated_by", "customer_id",
    "member_id", "person_id", "email", "email_address", "phone", "phone_number", "mobile", "first_name",
    "last_name", "full_name", "address", "birthday", "birth_date", "date_of_birth", "ip_address",
];

/// Whether a field of this name, without a mark, is worth a warning.
pub fn looks_personal(name: &str) -> bool {
    LOOKS.contains(&name)
}

#[cfg(test)]
mod tests {
    use super::looks_personal;

    #[test]
    fn only_the_whole_name_counts() {
        assert!(looks_personal("email"));
        assert!(!looks_personal("email_sent"));
    }
}
