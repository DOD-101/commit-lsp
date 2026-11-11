//! Command line interface of the `commit-lsp` binary.
//!
//! The binary always performs exactly one action, selected by a subcommand.

use std::path::PathBuf;

use clap::{Parser, Subcommand};

/// The parsed command line arguments.
#[derive(Parser)]
#[command(version, about)]
pub struct Cli {
    /// The action to perform.
    #[clap(subcommand)]
    pub action: Action,
}

/// The action selected on the command line.
#[derive(Subcommand)]
pub enum Action {
    /// Run the language server, speaking LSP over stdin/stdout.
    ///
    /// This is the mode an editor uses to talk to the server.
    Run,
    /// Lint the commit message in the given file and exit.
    ///
    /// Diagnostics are printed to stdout. The exit code is non-zero when the
    /// file contains diagnostics.
    Lint {
        /// File to lint
        file: PathBuf,
    },
    /// Check the environment and report the result.
    ///
    /// Verifies that the configuration files can be read and that the issue
    /// tracker is reachable.
    Checkhealth,
}
