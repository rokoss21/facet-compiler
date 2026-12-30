//! # CLI Commands Module
//!
//! This module contains all CLI command handlers for the FACET compiler.
//! Each command is implemented in its own module for better organization.

use clap::Parser;
use governor::{clock::DefaultClock, state::direct::NotKeyed, state::InMemoryState, RateLimiter};
use std::path::PathBuf;

pub type DefaultRateLimiter = RateLimiter<NotKeyed, InMemoryState, DefaultClock>;

pub mod agent;
pub mod artifact;
pub mod build;
pub mod canonical;
mod checkpoint;
pub mod codegen;
pub mod guard;
pub mod inspect;
pub mod mode_profile;
pub mod policy;
pub mod run;
pub(crate) mod runtime;
pub mod test;
pub use checkpoint::report;
#[cfg(not(target_family = "wasm"))]
mod trust;
pub mod verify;

/// Only validated outcome categories, never the private input or chain head (§13.12).
fn outcome_hash(reason: &str) -> anyhow::Result<String> {
    Ok(fct_engine::execution_chain_head(
        &serde_json::json!({"domain":"facet.outcome/1","reason":reason}),
        &[],
    )?)
}

/// Main CLI structure using clap for argument parsing
#[derive(Parser)]
#[command(name = "fct")]
#[command(about = "FACET compiler: 2.1.3 by default, 2.2.0-alpha.12, alpha.11, alpha.10, alpha.9, alpha.8, alpha.7, alpha.6, alpha.5, alpha.4, alpha.3, alpha.2 or alpha.1 by explicit @meta.facet_version", long_about = None)]
#[command(version)]
pub struct Cli {
    /// Enable verbose output
    #[arg(short, long, global = true)]
    pub verbose: bool,

    /// Disable progress bars
    #[arg(long)]
    pub no_progress: bool,

    /// Enable JSON logging
    #[arg(long)]
    pub json_logs: bool,

    #[command(subcommand)]
    pub command: Commands,
}

/// A positional §20 source or the original explicit option, never both.
#[derive(clap::Args)]
#[group(required = true, multiple = false)]
pub struct ContractPath {
    /// FACET source document
    #[arg(value_name = "FILE")]
    file: Option<PathBuf>,
    /// FACET source document (alternative to FILE)
    #[arg(short, long, value_name = "FILE")]
    input: Option<PathBuf>,
}

impl ContractPath {
    pub fn path(self) -> PathBuf {
        self.file.or(self.input).expect("clap requires a contract")
    }
}

#[derive(clap::Args)]
pub struct RunPaths {
    /// FACET source document; with FILE, --input supplies runtime JSON
    #[arg(value_name = "FILE", required_unless_present = "input")]
    file: Option<PathBuf>,
    /// Runtime JSON with FILE, otherwise the FACET source
    #[arg(short, long, value_name = "PATH")]
    input: Option<PathBuf>,
    /// Runtime JSON for the explicit --input FILE form
    #[arg(long, value_name = "JSON", conflicts_with = "file", requires = "input")]
    runtime_input: Option<PathBuf>,
}

impl RunPaths {
    pub fn paths(self) -> (PathBuf, Option<PathBuf>) {
        match self.file {
            Some(file) => (file, self.input),
            None => (
                self.input.expect("clap requires a contract"),
                self.runtime_input,
            ),
        }
    }
}

/// Available CLI commands
#[derive(clap::Subcommand)]
pub enum Commands {
    /// Parse, resolve, and validate a FACET document
    Build {
        #[command(flatten)]
        contract: ContractPath,
    },

    /// Inspect the parsed AST structure
    Inspect {
        #[command(flatten)]
        contract: ContractPath,

        /// Write resolved AST view to JSON file
        #[arg(long)]
        ast: Option<PathBuf>,

        /// Write dependency graph view to JSON file
        #[arg(long)]
        dag: Option<PathBuf>,

        /// Write layout allocation view to JSON file
        #[arg(long)]
        layout: Option<PathBuf>,

        /// Write effective policy view to JSON file
        #[arg(long)]
        policy: Option<PathBuf>,

        /// Layout budget for inspect preview
        #[arg(long, default_value_t = 4096)]
        budget: usize,

        /// Inspect in pure mode
        #[arg(long, conflicts_with = "exec")]
        pure: bool,

        /// Inspect in exec mode (default)
        #[arg(long)]
        exec: bool,
    },

    /// Render Core literal messages (alpha.10 through alpha.12, Pure; no layout or artifact)
    Core {
        #[arg(short, long)]
        input: PathBuf,
        /// Informational FACET Units if @context is absent
        #[arg(short, long, default_value_t = 4096)]
        budget: usize,
    },

    /// Run full pipeline: parse, resolve, validate, compute, and render
    Run {
        #[command(flatten)]
        paths: RunPaths,

        /// Token budget for context window (default: 4096)
        #[arg(short, long, default_value_t = 4096)]
        budget: usize,

        /// Shared gas limit for variables, message lenses and layout (default: 10000)
        #[arg(short = 'c', long, default_value_t = 10000)]
        context_budget: usize,

        /// Output format: json or pretty
        #[arg(short, long, default_value = "json")]
        format: String,

        /// Run in pure mode
        #[arg(long, conflicts_with = "exec")]
        pure: bool,

        /// Run in exec mode (default)
        #[arg(long)]
        exec: bool,
    },

    /// Run @test blocks
    Test {
        #[command(flatten)]
        contract: ContractPath,

        /// Filter tests by name pattern
        #[arg(short, long)]
        filter: Option<String>,

        /// Output format: summary, verbose, json
        #[arg(long, default_value = "summary")]
        output: String,

        /// Token budget for test execution
        #[arg(long, default_value_t = 4096)]
        budget: usize,

        /// Gas limit for test execution
        #[arg(long, default_value_t = 10000)]
        gas_limit: usize,

        /// Run tests in pure mode
        #[arg(long, conflicts_with = "exec")]
        pure: bool,

        /// Run tests in exec mode (default)
        #[arg(long)]
        exec: bool,
    },

    /// Replay a recorded attempt without a provider, tool or ledger
    Replay {
        #[arg(long)]
        artifact: PathBuf,
        /// Independently retained receipt head
        #[arg(long)]
        expected_head: String,
        /// Expected digest of the verified state snapshot
        #[arg(long)]
        expected_snapshot: String,
        /// Sanitized recorded JSON value (only for a successful result)
        #[arg(long)]
        result: Option<PathBuf>,
        /// Print the result of the pinned, synthetic stock example only
        #[arg(long, requires = "result")]
        show_fixture_result: bool,
    },

    /// Reconstruct Appendix F from an offline run journal without dispatching
    Report {
        #[arg(long)]
        journal: PathBuf,
        /// Include the verified private Appendix F artifact and journal head
        #[arg(long)]
        private: bool,
        /// Independently retained journal head (not the Appendix F head)
        #[arg(long)]
        expected_head: Option<String>,
    },

    /// Check an offline evidence chain and optionally require an Appendix F signature
    Verify {
        /// Appendix F artifact or facet.evidence/2 or /3 receipt
        #[arg(long)]
        artifact: PathBuf,

        /// Original execution profile (required for Appendix F)
        #[arg(long, value_parser = ["core", "hypervisor"], requires = "mode")]
        profile: Option<String>,

        /// Original execution mode (required for Appendix F)
        #[arg(long, value_parser = ["pure", "exec"], requires = "profile")]
        mode: Option<String>,

        /// Independently retained sha256:... head to compare against
        #[arg(long)]
        expected_head: Option<String>,

        /// Require Ed25519 verification using a separate local Appendix F trust file
        #[arg(long)]
        trust_policy: Option<PathBuf>,
    },

    /// Drive a contract through the host execution loop against a recorded script
    Agent {
        /// Input FACET file path
        #[arg(short, long)]
        input: PathBuf,

        /// Runtime input values for @input variables
        #[arg(long)]
        runtime_input: Option<PathBuf>,

        /// Recorded model turns and tool results
        #[arg(long)]
        script: PathBuf,

        /// Retain private evidence in a new file (default: memory only)
        #[arg(long)]
        artifact: Option<PathBuf>,

        /// Durable checkpoints (alpha.7 through alpha.12 exec; both paths must be new)
        #[arg(long, requires = "artifact")]
        journal: Option<PathBuf>,

        /// Layout budget when the document does not set one
        #[arg(long, default_value = "4096")]
        budget: usize,

        /// Shared gas limit for variables, message lenses and layout
        #[arg(long, default_value = "10000")]
        context_budget: usize,

        /// Stop after this many turns
        #[arg(long, default_value = "8")]
        max_turns: usize,

        #[command(flatten)]
        bounds: agent::RunBounds,

        /// Replay recorded responses: openai-compat, openai-responses, anthropic-messages, or openai-chat-sse (feature: streaming)
        #[arg(long)]
        provider: Option<String>,

        /// Model name to render into the provider request
        #[arg(long)]
        model: Option<String>,

        /// Pure mode
        #[arg(long)]
        pure: bool,

        /// Exec mode (default)
        #[arg(long)]
        exec: bool,
    },

    /// Generate SDK from FACET interfaces
    Codegen {
        #[command(flatten)]
        contract: ContractPath,

        /// Output directory (otherwise create a new facet-sdk-<language> directory)
        #[arg(short, long)]
        output: Option<PathBuf>,

        /// Target language: typescript, python, rust
        #[arg(short, long, visible_alias = "lang", default_value = "typescript")]
        language: String,

        /// SDK name (default: derived from input file)
        #[arg(long)]
        name: Option<String>,
    },
}
