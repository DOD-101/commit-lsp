use std::{fs::File, io::Read as _};

use directories::ProjectDirs;
use serde::Deserialize;
use tower_lsp::lsp_types;
use tracing::info;

use crate::{
    git::get_repo_root,
    healthcheck::{HealthReport, ResultExt},
    issue_tracker::IssueTrackerType,
};

#[derive(Deserialize, Debug, Clone, Default)]
pub struct User {
    pub remotes: Vec<Remote>,
}

#[derive(Deserialize, Debug, Clone)]
pub struct Remote {
    pub host: String,
    pub credentials_command: Option<Vec<String>>,

    pub issue_tracker_type: Option<IssueTrackerType>,
    pub issue_tracker_url: Option<String>,
}

#[derive(Deserialize, Debug, Clone, Default)]
pub struct Repository {
    #[serde(default)]
    pub types: Vec<CommitElementDefinition>,
    #[serde(default)]
    pub scopes: Vec<CommitElementDefinition>,

    #[serde(default)]
    pub lint: LintConfig,

    pub issue_tracker_type: Option<IssueTrackerType>,
    pub issue_tracker_url: Option<String>,
}

#[derive(Deserialize, Debug, Clone, Default)]
pub struct CommitElementDefinition {
    pub name: String,
    pub summary: String,
    pub description: String,
    #[serde(default)]
    pub scope: ScopeRequirement,
}

#[derive(Deserialize, Debug, Clone, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ScopeRequirement {
    Required,
    #[default]
    Optional,
    Disallowed,
}

#[derive(Deserialize, Debug, Clone, Default)]
pub struct LintConfig {
    #[serde(default)]
    pub severity: LintSeverityConfig,
}

#[derive(Deserialize, Debug, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum CommitSeverity {
    Error,
    Warning,
    Information,
    Hint,
}

impl From<CommitSeverity> for lsp_types::DiagnosticSeverity {
    fn from(sev: CommitSeverity) -> Self {
        match sev {
            CommitSeverity::Error => Self::ERROR,
            CommitSeverity::Warning => Self::WARNING,
            CommitSeverity::Information => Self::INFORMATION,
            CommitSeverity::Hint => Self::HINT,
        }
    }
}

macro_rules! lints {
    ($( $field:ident: $default:expr ),* $(,)?) => {
        pastey::paste! {
            #[derive(Deserialize, Debug, Clone, Copy)]
            pub struct LintSeverityConfig {
                $(
                    #[serde(default = "default_" $field)]
                    pub $field: CommitSeverity,
                )*
            }

            impl Default for LintSeverityConfig {
                fn default() -> Self {
                    Self {
                        $($field: [<default_ $field>](),)*
                    }
                }
            }

            $(fn [<default_ $field>]() -> CommitSeverity { $default })*
        }
    };
}

lints! {
    malformed_header: CommitSeverity::Error,
    unknown_type: CommitSeverity::Warning,
    missing_scope: CommitSeverity::Hint,
    unknown_scope: CommitSeverity::Warning,
}

impl User {
    pub fn load_default_file(health: &mut HealthReport) -> Self {
        health.set_context("User Configuration");

        let proj_dir = ProjectDirs::from("at", "texel", "commit-lsp").unwrap();
        let dir = proj_dir.config_dir();

        let config_path = dir.join("config.toml");

        let check = health.start(format!("open config file ('{}')", config_path.display()));
        if !config_path.exists() {
            info!("Using default config");
            check.info("File does not exist, using default config.");
            return Default::default();
        }
        let text = (|| {
            let mut config_file = File::open(&config_path)?;

            let mut text = String::new();
            config_file.read_to_string(&mut text)?;

            std::io::Result::Ok(text)
        })()
        .finish_check(check)
        .unwrap();

        info!("Loading config file '{path}'", path = config_path.display());
        toml::from_str(&text)
            .report(health, "parse config")
            .expect("Failed to parse config!")
    }

    /// Finds remote specific configuration for a given url, if it exists.
    ///
    /// Matching happens via a simple substring match of the `host` setting.
    /// The first host that is contained in the url is picked.
    pub fn remote_specific_configuration(&self, url: &str) -> Option<&Remote> {
        self.remotes.iter().find(|r| url.contains(&r.host))
    }
}

impl Repository {
    pub fn load_default_file(health: &mut HealthReport) -> Self {
        health.set_context("Repository Configuration");

        let root_folder = get_repo_root()
            .report(health, "is inside git repository")
            .unwrap();

        let config_path = root_folder.join(".commit-lsp.toml");

        let check = health.start(format!("open config file ('{}')", config_path.display()));
        if !config_path.exists() {
            info!("Using default config");
            check.info("File does not exist, using default config.");
            return Default::default();
        }
        let text = (|| {
            let mut config_file = File::open(&config_path)?;

            let mut text = String::new();
            config_file.read_to_string(&mut text)?;

            std::io::Result::Ok(text)
        })()
        .finish_check(check)
        .unwrap();

        info!("Loading config file '{path}'", path = config_path.display());
        toml::from_str(&text)
            .report(health, "parse config")
            .expect("Failed to parse config!")
    }
}
