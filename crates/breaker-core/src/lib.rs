//! Pure circuit-breaker state machine.
//!
//! Nothing in this crate reads a clock, spawns a thread or awaits a future.
//! Every instant enters as a `Duration` measured from an origin the caller
//! chooses, which is what makes the whole lifecycle testable with literal
//! timestamps.
//!
mod breaker;
mod config;
// EN: test-only helpers; absent from normal builds.
// PT: utilitários só de teste; ausentes no build normal.
#[cfg(test)]
mod testutil;
mod types;
mod window;

pub use breaker::Breaker;
pub use config::{Config, ConfigError};
pub use types::{Outcome, Permit, Phase, Reason, Rejected, Snapshot, Transition};
pub use window::Counts;
