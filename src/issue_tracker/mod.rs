//! Access to the tickets of the remote issue tracker.
//!
//! The tracker itself is abstracted behind the [`IssueTrackerAdapter`] trait.
//! An adapter for each supported tracker lives in its own module.
//!
//! [`IssueTracker`] wraps an adapter and adds a cache in front of it, so that
//! hover and completion requests do not hit the network for every ticket.

use std::string::FromUtf8Error;
use std::{collections::BTreeMap, sync::Mutex};

use async_trait::async_trait;

mod builder;
use ::gitlab::GitlabError;
use ::gitlab::RestError;
use ::gitlab::api::ApiError;
pub use builder::Builder;
pub use builder::IssueTrackerType;
use git_url_parse::GitUrlParseError;

mod azure;
mod demo;
mod github;
mod gitlab;

/// A connection to the issue tracker of the current repository.
///
/// Wraps the tracker specific adapter and caches the tickets that were
/// retrieved from it.
pub struct IssueTracker {
    /// The tracker specific implementation.
    remote: Box<dyn IssueTrackerAdapter>,
    /// The tickets that were retrieved so far, by id.
    ticket_cache: Mutex<BTreeMap<u64, Ticket>>,
}

impl IssueTracker {
    /// Create a tracker for the given adapter.
    fn new(adapter: Box<dyn IssueTrackerAdapter>) -> Self {
        Self {
            remote: adapter,
            ticket_cache: Default::default(),
        }
    }

    /// Retrieve all tickets from the tracker and fill the cache with them.
    ///
    /// This is called once after the server was initialized, so that
    /// completions are available without waiting for a network round trip.
    pub async fn request_ticket_information(&self) -> Result<Vec<Ticket>, UpstreamError> {
        let ids = self.remote.list_ticket_numbers().await?;

        let tickets = self.remote.get_ticket_details(&ids).await?;

        self.ticket_cache
            .lock()
            .unwrap()
            .extend(tickets.iter().map(|t| (t.id(), t.clone())));

        Ok(tickets)
    }

    /// Get all tickets that are currently cached.
    pub fn list_tickets(&self) -> Vec<Ticket> {
        self.ticket_cache
            .lock()
            .unwrap()
            .values()
            .cloned()
            .collect()
    }

    /// Get the details of a single ticket.
    ///
    /// The cache is consulted first. Unknown tickets are requested from the
    /// tracker and added to the cache. Returns `None` if the tracker does not
    /// know the ticket.
    pub async fn get_ticket_details(&self, id: u64) -> Result<Option<Ticket>, UpstreamError> {
        if let Some(ticket) = self.ticket_cache.lock().unwrap().get(&id) {
            return Ok(Some(ticket.clone()));
        }

        let tickets = self.remote.get_ticket_details(&[id]).await?;

        let Some(ticket) = tickets.first() else {
            return Ok(None);
        };

        assert_eq!(ticket.id(), id);
        self.ticket_cache.lock().unwrap().insert(id, ticket.clone());

        Ok(Some(ticket.clone()))
    }
}

/// A ticket of the issue tracker.
///
/// The same representation is used for all trackers, so that the rest of the
/// application does not need to know which tracker a ticket came from.
#[derive(Debug, Clone)]
pub struct Ticket {
    /// The id of the ticket within its tracker.
    id: u64,
    /// The short title of the ticket.
    title: String,
    /// The long description of the ticket.
    text: String,
}

impl Ticket {
    /// Create a new ticket.
    pub(super) fn new(id: u64, title: String, text: String) -> Self {
        Self { id, title, text }
    }

    /// Get the id of the ticket.
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Get the short title of the ticket.
    pub fn title(&self) -> &str {
        self.title.as_ref()
    }

    /// Get the long description of the ticket.
    pub fn text(&self) -> &str {
        self.text.as_ref()
    }
}

/// An error that occurred while talking to the issue tracker.
#[derive(Debug)]
pub enum UpstreamError {
    /// Input/Output with the remote failed (e.g. no internet connection).
    Io(std::io::Error),

    /// Authentication failed
    Authentication,

    /// Unspecified other errors.
    Other(String),
}

impl std::fmt::Display for UpstreamError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use UpstreamError as U;
        match self {
            U::Io(underlying) => write!(f, "IO Error interacting with remote: {underlying}"),
            U::Authentication => write!(f, "Authentication failed"),
            U::Other(msg) => write!(f, "{msg}"),
        }
    }
}

impl From<std::io::Error> for UpstreamError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<GitUrlParseError> for UpstreamError {
    fn from(value: GitUrlParseError) -> Self {
        Self::Other(value.to_string())
    }
}

impl From<FromUtf8Error> for UpstreamError {
    fn from(value: FromUtf8Error) -> Self {
        Self::Other(value.to_string())
    }
}

impl From<reqwest::Error> for UpstreamError {
    fn from(value: reqwest::Error) -> Self {
        Self::Io(std::io::Error::other(
            value.without_url(),
        ))
    }
}

impl From<ApiError<RestError>> for UpstreamError {
    fn from(value: ApiError<RestError>) -> Self {
        match value {
            ApiError::Client {
                source: RestError::AuthError { .. },
            } => Self::Authentication,
            ApiError::Auth { .. } => Self::Authentication,
            ApiError::Client {
                source: RestError::Communication { source },
            } => source.into(),
            _ => Self::Other(value.to_string()),
        }
    }
}

impl From<GitlabError> for UpstreamError {
    fn from(value: GitlabError) -> Self {
        match value {
            GitlabError::AuthError { .. } => Self::Authentication,
            GitlabError::Communication { source } => source.into(),
            GitlabError::Api { source } => source.into(),
            _ => Self::Other(value.to_string()),
        }
    }
}

impl std::error::Error for UpstreamError {}

/// The abstract interface to an issue tracker.
///
/// Implemented once per supported tracker. All methods are fallible, so that
/// network and authentication problems can be reported to the user.
#[async_trait]
trait IssueTrackerAdapter: Send + Sync {
    /// List the ids of all tickets assigned to the current user.
    async fn list_ticket_numbers(&self) -> Result<Vec<u64>, UpstreamError>;

    /// Request additional detail (like title or description) for the given IDs from upstream.
    /// If any IDs are invalid, then they will not be included in the result Vec.
    async fn get_ticket_details(&self, ids: &[u64]) -> Result<Vec<Ticket>, UpstreamError>;
}
