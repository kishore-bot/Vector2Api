//! Tests of the mail module. A fake relay runs on loopback (`fake`), and the send path
//! is run against it without TLS (`send_cases`). Pure rules are tested in `pure_cases`.
//! The TLS handshake and the settings parser need the engine's Args and certificates,
//! so they are not tested here (see the report).

mod fake;
mod pure_cases;
mod send_cases;
