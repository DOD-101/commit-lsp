//! `commit-lsp` is a language server that validates and assists with
//! conventional commit messages.
//!
//! # Actions
//!
//! See [`cli::Action`] for different actions. Or run `commit-lsp help`.
//!
//! ## Module overview
//!
//! | Module | Responsibility |
//! |---|---|
//! | [`cli`] | Command line parsing. Defines the available actions. |
//! | [`config`] | The user and repository configuration files. Defines commit types, scopes and lint severities. |
//! | [`analysis`] | The core logic. Parses a commit message and derives diagnostics from it. |
//! | [`lsp`] | The LSP server. Bridges the editor protocol to [`analysis`] and the issue tracker. |
//! | [`issue_tracker`] | Access to tickets of the remote issue tracker (GitHub, GitLab, Azure DevOps). |
//! | [`git`] | Queries the local git repository for the remote url and the repository root. |
//! | [`healthcheck`] | Collects and prints the results of environment checks. |
//! | [`text_util`] | Small string helpers and the lazily initialized [`regex!`] macro. |
//!
//! ## Data flow
//!
//! Startup loads two configuration files: a per-user one and a per-repository
//! one. The repository configuration defines which commit types and scopes are
//! valid, and how severe each lint should be. The user configuration defines
//! per-remote settings, most importantly how credentials for the issue tracker
//! are obtained.
//!
//! The remote url of the current repository determines which issue tracker
//! adapter is used. The adapter is wrapped in an [`issue_tracker::IssueTracker`],
//! which caches tickets so that hovers and completions do not hit the network
//! for every request.
//!
//! While the server runs, the editor sends the full document text on every
//! change. The text is handed to an [`analysis::State`], which parses the
//! header line and produces diagnostics. Diagnostics are published back to the
//! editor. Hover and completion requests are answered from the same state and
//! the ticket cache.
//!
//! ## Extension points
//!
//! New issue trackers are added by implementing the internal
//! `IssueTrackerAdapter` trait in a new module of [`issue_tracker`] and
//! adding a variant to [`issue_tracker::IssueTrackerType`].

use std::{fs::File, io::Read, process::ExitCode, sync::Mutex};

use clap::Parser as _;
use cli::Cli;
use git::guess_repo_url;
use healthcheck::{ComponentState, HealthReport, OptionExt, ResultExt};
use issue_tracker::IssueTracker;
use tracing::{info, trace};

pub mod analysis;
mod cli;
pub mod issue_tracker;
mod lsp;

pub mod healthcheck;

pub mod config;

pub mod git;

pub mod text_util;

/// Entry point of the binary.
///
/// Parses the command line and dispatches to the selected action.
/// Returns a non-zero exit code only when the `lint` action found diagnostics.
#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();

    if cfg!(debug_assertions) {
        let log_file = File::create("commit-lsp.log").expect("Failed to create log file");
        let subscriber = tracing_subscriber::fmt()
            .without_time()
            .pretty()
            .with_writer(Mutex::new(log_file))
            .finish();
        tracing::subscriber::set_global_default(subscriber).unwrap();
    }

    match cli.action {
        cli::Action::Run => {
            let mut health = HealthReport::silent();
            let user_config = config::User::load_default_file(&mut health);
            let repo_config = config::Repository::load_default_file(&mut health);
            trace!("Using config: {:?}", repo_config);
            let remote = initialize_issue_tracker(&user_config, &mut health);
            let analysis = analysis::State::new(repo_config);
            lsp::run_stdio(analysis, remote).await;
        }
        cli::Action::Lint { file } => {
            let mut health = HealthReport::silent();
            let mut text = String::new();
            File::open(&file)
                .unwrap()
                .read_to_string(&mut text)
                .unwrap();
            let repo_config = config::Repository::load_default_file(&mut health);
            return analyse_commit(repo_config, &text);
        }
        cli::Action::Checkhealth => {
            let mut health = HealthReport::new("commit-lsp");
            let user_config = config::User::load_default_file(&mut health);
            let _repo_config = config::Repository::load_default_file(&mut health);
            let remote = initialize_issue_tracker(&user_config, &mut health);

            if let Some(remote) = remote.report(&mut health, "Issue tracker initialized") {
                let check = health.start("request tickets");
                match remote.request_ticket_information().await {
                    Ok(tickets) if !tickets.is_empty() => {
                        let example = tickets.first().unwrap();
                        check.ok_with(format!(
                            "Example ticket: #{} '{}'",
                            example.id(),
                            example.title()
                        ));
                    }
                    Ok(_) => {
                        check.warn("Got empty list of tickets");
                    }
                    Err(e) => {
                        check.error(e.to_string());
                    }
                }
            }
        }
    }

    ExitCode::SUCCESS
}

/// Analyse a commit message and print the diagnostics to stdout.
///
/// Used by the `lint` action. The exit code signals whether the message
/// produced any diagnostics.
fn analyse_commit(config: config::Repository, text: &str) -> ExitCode {
    let mut state = analysis::State::new(config);
    state.update_text(text);
    let diagnostics = state.all_diagnostics();

    for diag in &diagnostics {
        println!("{diag}");
    }

    if diagnostics.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// Set up the issue tracker for the current repository.
///
/// The tracker type is taken from the remote specific user configuration when
/// present, otherwise it is guessed from the remote url. Returns `None` when
/// no tracker could be set up, in which case the server still works but offers
/// no ticket support.
fn initialize_issue_tracker(
    config: &config::User,
    health: &mut HealthReport,
) -> Option<IssueTracker> {
    health.set_context("Issue Tracker");

    let check = health.start("retrieve repo url");
    let remote_url = guess_repo_url();
    match &remote_url {
        Ok(url) => check.ok_with(url.to_string()),
        Err(_) => check.error("Failed to get remote url"),
    }
    let remote_url = remote_url.ok()?;

    info!("Using git url '{remote_url}'");
    let mut builder = issue_tracker::Builder::new(remote_url.clone());

    let remote_config = config.remote_specific_configuration(&remote_url.to_string());
    health.report(
        "Check for remote specific user config",
        if remote_config.is_some() {
            ComponentState::Ok(None)
        } else {
            ComponentState::Info("None found".into())
        },
    );

    let mut do_guess = true;

    if let Some(remote_config) = remote_config {
        let report = health.start("Check for configured issue tracker");

        if let Some(tracker) = remote_config.issue_tracker_type {
            report.ok_with(tracker.to_string());
            builder.tracker_type = Some(tracker);
            do_guess = false;
        } else {
            report.info("None configured, continue to guess");
        }
    }

    if do_guess {
        builder
            .tracker_type
            .report_with_some(health, "Guess used issue tracker");
    }

    if let Some(remote_config) = remote_config {
        builder.add_remote_config(health, remote_config.clone());
    }

    builder.build(health)
}
