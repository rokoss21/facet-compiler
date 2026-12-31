//! Native host API for the FACET compiler. No provider transport or CLI
//! argument parsing is used by compile, guarded invocation, replay or verify.

mod cli;
mod commands;

#[cfg(all(feature = "http-transport", not(target_family = "wasm")))]
pub use commands::agent::http;

#[doc(hidden)]
pub use cli::main as cli_main;
pub use commands::runtime::{
    compile, replay, verify, CompileOptions, ReadSession, Runtime, RuntimeError, TrustedScope,
    WriteOptions, WriteSession,
};
pub use fct_engine::{ActionLimit, ActionLimits, Cancellation, ExecutionMode};
pub use fct_engine::{ConfirmedOutcome, OperationLedger};
pub use fct_render::GuardDecision;
