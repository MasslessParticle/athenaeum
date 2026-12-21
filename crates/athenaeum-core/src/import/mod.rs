//! Import: copy a night from a card, drive or network folder into the library and catalog it.
//!
//! The contract (tables, states, wire types, rules) is `docs/design/2026-12-21-import.md`. The source is only ever
//! opened for reading: nothing in this module, tests included, writes below it.

pub mod classify;
pub mod db;
pub mod known;
pub mod models;
pub mod night;
pub mod plan;
pub mod source;
pub mod template;

#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;
