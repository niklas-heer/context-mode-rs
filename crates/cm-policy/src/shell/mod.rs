//! The shell, parsed and not matched with patterns (HK-4).

mod analyze;
mod inline;
mod open;
mod options;
mod parse;
mod tools;

pub use analyze::{Analysis, Call, analyze};
pub use tools::host_of;
