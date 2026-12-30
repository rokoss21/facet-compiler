//! # FACET compiler entry point
//!
//! This is the main entry point for the FACET compiler. It provides a CLI interface
//! for building, running, and testing FACET documents.

use crate::commands;

use clap::Parser;
use commands::{Cli, Commands, DefaultRateLimiter};
use governor::{Quota, RateLimiter};
use nonzero_ext::nonzero;
use std::io::IsTerminal;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt, Layer};

pub fn main() -> anyhow::Result<()> {
    // Parse command line arguments
    let cli = Cli::parse();

    // Setup logging
    setup_logging(&cli);

    // Setup rate limiting
    let rate_limiter = setup_rate_limiter();

    // Execute command
    match cli.command {
        Commands::Replay {
            artifact,
            expected_head,
            expected_snapshot,
            result,
            show_fixture_result,
        } => commands::verify::execute_replay(
            &artifact,
            &expected_head,
            &expected_snapshot,
            result.as_deref(),
            show_fixture_result,
        ),
        Commands::Report {
            journal,
            private,
            expected_head,
        } => commands::report(&journal, expected_head.as_deref(), private),
        Commands::Verify {
            artifact,
            profile,
            mode,
            expected_head,
            trust_policy,
        } => commands::verify::execute_verify(
            &artifact,
            profile.as_deref().zip(mode.as_deref()),
            expected_head.as_deref(),
            trust_policy.as_deref(),
        ),
        Commands::Build { contract } => commands::build::execute_build(
            contract.path(),
            cli.verbose,
            cli.no_progress,
            &rate_limiter,
        ),
        Commands::Inspect {
            contract,
            ast,
            dag,
            layout,
            policy,
            budget,
            pure,
            exec,
        } => commands::inspect::execute_inspect(
            contract.path(),
            ast,
            dag,
            layout,
            policy,
            budget,
            pure,
            exec,
            &rate_limiter,
        ),
        Commands::Core { input, budget } => commands::run::execute_core(&input, budget),
        Commands::Run {
            paths,
            budget,
            context_budget,
            format,
            pure,
            exec,
        } => {
            let (input, runtime_input) = paths.paths();
            commands::run::execute_run(
                input,
                runtime_input,
                budget,
                context_budget,
                format,
                pure,
                exec,
                cli.no_progress,
                &rate_limiter,
            )
        }
        Commands::Test {
            contract,
            filter,
            output,
            budget,
            gas_limit,
            pure,
            exec,
        } => commands::test::execute_test(
            contract.path(),
            filter,
            output,
            budget,
            gas_limit,
            pure,
            exec,
            &rate_limiter,
        ),
        Commands::Agent {
            input,
            runtime_input,
            script,
            artifact,
            journal,
            budget,
            context_budget,
            max_turns,
            bounds,
            provider,
            model,
            pure,
            exec,
        } => commands::agent::execute_agent(
            input,
            runtime_input,
            script,
            artifact,
            journal,
            budget,
            context_budget,
            max_turns,
            bounds,
            provider,
            model,
            pure,
            exec,
        ),
        Commands::Codegen {
            contract,
            output,
            language,
            name,
        } => commands::codegen::execute_codegen(
            contract.path(),
            output,
            language,
            name,
            &rate_limiter,
        ),
    }
}

/// Setup logging configuration based on CLI flags
fn setup_logging(cli: &Cli) {
    // Diagnostics go to stderr: stdout carries machine-readable output
    // (Canonical JSON from `run`, reports from `test`) and must stay pipeable.
    let level = if cli.verbose {
        tracing::Level::DEBUG
    } else {
        tracing::Level::INFO
    };

    if cli.json_logs {
        tracing_subscriber::registry()
            .with(
                tracing_subscriber::fmt::layer()
                    .json()
                    .with_writer(std::io::stderr)
                    .with_filter(tracing_subscriber::filter::LevelFilter::from_level(level)),
            )
            .init();
    } else {
        tracing_subscriber::fmt()
            .with_max_level(level)
            .with_writer(std::io::stderr)
            .with_ansi(std::io::stderr().is_terminal())
            .init();
    }
}

/// Setup rate limiting for CLI commands
fn setup_rate_limiter() -> DefaultRateLimiter {
    RateLimiter::direct(
        Quota::per_second(nonzero!(10u32)), // Allow 10 requests per second
    )
}
