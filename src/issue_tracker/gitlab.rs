//! GitLab issue tracker.
//!
//! Uses the official `gitlab` crate to talk to the GitLab API.

use async_trait::async_trait;
use gitlab::api::{AsyncQuery, issues::IssueState};
use secure_string::SecureString;
use serde::Deserialize;
use tokio::sync::OnceCell;

use super::{IssueTrackerAdapter, Ticket, UpstreamError, builder::TrackerConfig};

/// A connection to a GitLab instance.
pub struct Gitlab {
    /// The API client, created lazily.
    client: OnceCell<gitlab::AsyncGitlab>,
    /// The host of the GitLab instance.
    host: String,
    /// The API token.
    token: SecureString,
    /// The project, in the form `owner/name`.
    project: String,
}

impl Gitlab {
    /// Create a tracker for the project given in the configuration.
    ///
    /// Returns `None` if the url is incomplete or no credentials are
    /// available.
    pub fn new(config: TrackerConfig) -> Option<Self> {
        let project = format!("{}/{}", config.url.owner?, config.url.name);
        Some(Self {
            client: Default::default(),
            host: config.url.host?,
            token: config.secret?,
            project,
        })
    }

    /// Get the API client, creating it on first use.
    async fn client(&self) -> Result<&gitlab::AsyncGitlab, UpstreamError> {
        Ok(self
            .client
            .get_or_try_init(|| async {
                gitlab::GitlabBuilder::new(&self.host, self.token.unsecure())
                    .build_async()
                    .await
            })
            .await?)
    }
}

#[async_trait]
impl IssueTrackerAdapter for Gitlab {
    async fn list_ticket_numbers(&self) -> Result<Vec<u64>, UpstreamError> {
        let request = gitlab::api::issues::ProjectIssues::builder()
            .state(IssueState::Opened)
            .project(&self.project)
            .build()
            .expect("Failed to build request");

        let issues: Vec<Issue> = request.query_async(self.client().await?).await?;

        Ok(issues.into_iter().map(|i| i.iid).collect())
    }

    async fn get_ticket_details(&self, ids: &[u64]) -> Result<Vec<Ticket>, UpstreamError> {
        let request = gitlab::api::issues::ProjectIssues::builder()
            .iids(ids.iter().copied())
            .project(&self.project)
            .build()
            .expect("Failed to build request");

        let issues: Vec<Issue> = request.query_async(self.client().await?).await?;

        Ok(issues
            .into_iter()
            .map(|i| Ticket::new(i.iid, i.title, i.description))
            .collect())
    }
}

/// A GitLab issue as returned by the API.
#[derive(Deserialize, Clone, Debug)]
struct Issue {
    /// The id of the issue within its project.
    iid: u64,
    /// The issue title.
    title: String,
    /// The issue description.
    description: String,
}
