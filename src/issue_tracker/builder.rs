//! Construction of the issue tracker.
//!
//! The builder collects the pieces of information needed to talk to an issue
//! tracker: the url, the credentials and the type of the tracker. It then
//! creates the matching adapter.

use std::{ffi::OsStr, fmt::Display, process::Command};

use git_url_parse::GitUrl;
use secure_string::SecureString;
use serde::Deserialize;
use tracing::warn;

use crate::{
    config::Remote,
    healthcheck::{HealthReport, ResultExt},
};

use super::{
    IssueTracker, IssueTrackerAdapter, azure::AzureDevops, demo::DemoAdapter, github::Github,
};

/// The kind of issue tracker to use.
#[derive(Copy, Clone, Debug, Deserialize)]
pub enum IssueTrackerType {
    /// A tracker that reads tickets from a local folder.
    ///
    /// Used for development and demos.
    Demo,
    /// GitLab, either self hosted or gitlab.com.
    Gitlab,
    /// GitHub.
    Github,
    /// Azure DevOps.
    AzureDevOps,
}

impl Display for IssueTrackerType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}",
            match self {
                IssueTrackerType::Demo => "<DEMO>",
                IssueTrackerType::Gitlab => "Gitlab",
                IssueTrackerType::Github => "Github",
                IssueTrackerType::AzureDevOps => "Azure DevOps",
            }
        )
    }
}

impl IssueTrackerType {
    /// Guess the tracker type from the url of the git remote.
    ///
    /// Returns `None` for hosts that are not recognised.
    pub fn guess_from_url(url: &GitUrl) -> Option<Self> {
        if cfg!(debug_assertions) && std::env::var("COMMIT_LSP_DEMO_FOLDER").is_ok() {
            return Some(Self::Demo);
        }

        match url.host.as_ref()?.as_str() {
            "ssh.dev.azure.com" | "dev.azure.com" => Some(Self::AzureDevOps),
            "github.com" => Some(Self::Github),
            host if host.contains("gitlab") => Some(Self::Gitlab),
            _ => None,
        }
    }
}

/// Collects the settings needed to create an issue tracker.
pub struct Builder {
    /// The type of the tracker to create.
    ///
    /// Pre-filled with the type guessed from the url, but can be overridden
    /// by the configuration.
    pub tracker_type: Option<IssueTrackerType>,
    /// The url of the tracker.
    url: GitUrl,
    /// The command used to obtain the credentials.
    credential_command: Option<Vec<String>>,
}

/// The settings shared by all tracker adapters.
pub(super) struct TrackerConfig {
    /// The url of the tracker.
    pub url: GitUrl,
    /// The API token, if one could be obtained.
    pub secret: Option<SecureString>,
}

impl Builder {
    /// Create a builder for the tracker at the given url.
    ///
    /// The tracker type is guessed from the url.
    pub fn new(url: GitUrl) -> Self {
        Self {
            tracker_type: IssueTrackerType::guess_from_url(&url),
            url,
            credential_command: None,
        }
    }

    /// Apply the settings of a remote specific configuration.
    ///
    /// Takes the credentials command and the url override from the
    /// configuration.
    pub fn add_remote_config(&mut self, health: &mut HealthReport, config: Remote) {
        self.credential_command = config.credentials_command;
        if let Some(url_override) = config.issue_tracker_url {
            let report = health.start("Apply url overwrite");
            let parsed = GitUrl::parse(&url_override);
            match parsed {
                Ok(url) => {
                    self.url = url.clone();
                    report.ok_with(url.trim_auth().to_string());
                }
                Err(err) => {
                    report.error(err.to_string());
                }
            }
            self.url = GitUrl::parse(&url_override).expect("URL override is not a valid url!");
        }
    }

    /// Create the issue tracker.
    ///
    /// Obtains the credentials and creates the adapter for the configured
    /// tracker type. Returns `None` if no tracker type is known or if the
    /// tracker could not be created.
    pub fn build(self, health: &mut HealthReport) -> Option<IssueTracker> {
        let mut secret = None;
        let report = health.start("Check for credentials command");
        if let Some(cmd) = self.credential_command {
            report.ok_with(cmd.join(" "));
            secret = get_credentials(&cmd).report(health, "Get credentials");
        } else {
            report.info("None configured")
        }

        let cfg = TrackerConfig {
            url: self.url,
            secret,
        };

        let adapter: Box<dyn IssueTrackerAdapter> = match self.tracker_type? {
            IssueTrackerType::Demo => Box::new(DemoAdapter::new(
                std::env::var("COMMIT_LSP_DEMO_FOLDER").unwrap().into(),
            )),
            IssueTrackerType::Gitlab => Box::new(super::gitlab::Gitlab::new(cfg)?),
            IssueTrackerType::Github => Box::new(Github::new(cfg)?),
            IssueTrackerType::AzureDevOps => Box::new(AzureDevops::new(cfg)?),
        };

        Some(IssueTracker::new(adapter))
    }
}

/// Run the credentials command and return its output as a secret.
///
/// The output is trimmed and treated as the API token of the tracker.
fn get_credentials(cmdline: &[impl AsRef<OsStr>]) -> Option<SecureString> {
    let pat = {
        let (cmd, args) = cmdline.split_first()?;

        let out = Command::new(cmd).args(args).output().unwrap();
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr).to_string();
            let code = out.status.code();
            warn!(stderr, ?code, "Failed to execute credentials command!");
            return None;
        }
        String::from_utf8(out.stdout).unwrap().trim().into()
    };
    Some(pat)
}
