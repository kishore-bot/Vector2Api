//! Tests of every rule. The store is in memory and keeps the promises of the
//! trait; the module itself never runs on it.

mod helpers;
mod memory;
mod webauthn_vectors;

mod admin;
mod attacks;
mod admin_two_step;
mod ends;
mod cleaning;
mod dpop;
mod challenges;
mod code_for_changes;
mod races;
mod tables;
mod keys;
mod limited;
mod lock;
mod notices;
mod outside;
mod passkey_code;
mod passkeys;
mod publish;
mod reset;
mod rules;
mod rotate;
mod sessions;
mod settings;
mod tokens;
mod two_step;
mod web;
mod fresh;
