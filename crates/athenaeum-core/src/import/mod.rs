//! Import: copy a night from a card, drive or network folder into the library and catalog it.
//!
//! The contract (tables, states, wire types, rules) is `docs/design/2026-12-21-import.md`. The source is only ever
//! opened for reading: nothing in this module writes below it. Tests build their own source and watch it
//! (`test_support::Bench`).

/// A place in the copy where a test can watch, fail or kill it (`fault`). `Ok(())` in any build without tests.
macro_rules! fault {
    ($point:ident, $path:expr) => {{
        #[cfg(test)]
        let outcome = crate::import::fault::hit(crate::import::fault::Point::$point, $path);
        #[cfg(not(test))]
        let outcome: std::io::Result<()> = {
            let _: &std::path::Path = $path;
            Ok(())
        };
        outcome
    }};
}

pub mod active;
mod catalog;
pub mod classify;
mod copy;
pub mod db;
mod device;
mod follow_up;
pub mod known;
pub mod models;
pub mod night;
pub mod plan;
pub mod run;
pub mod source;
pub mod template;

#[cfg(test)]
mod copy_tests;
#[cfg(test)]
mod fault;
#[cfg(all(test, feature = "render", feature = "solver"))]
mod run_tests;
#[cfg(test)]
mod second_tests;
#[cfg(test)]
pub(crate) mod test_support;
#[cfg(test)]
mod tests;
