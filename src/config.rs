//! Configuration of `commit-lsp`.
//!
//! There are two configuration files with different scopes.
//!
//! * The *user* configuration lives in the platform specific configuration
//!   directory and holds settings that apply to all repositories of the user.
//!   Most importantly it maps git remotes to issue tracker settings.
//! * The *repository* configuration lives at the root of the git repository
//!   and holds settings that apply to a single project, such as the allowed
//!   commit types and scopes.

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

/// The user wide configuration.
///
/// Loaded from the platform specific configuration directory. This file is
/// optional; a missing file yields the default configuration.
#[derive(Deserialize, Debug, Clone, Default)]
pub struct User {
    /// Per remote overrides.
    ///
    /// The first entry whose `host` is contained in the remote url is used.
    pub remotes: Vec<Remote>,
}

/// Settings that apply to a single git remote.
#[derive(Deserialize, Debug, Clone)]
pub struct Remote {
    /// The host of the remote.
    ///
    /// Matched as a substring against the remote url, so `github.com` matches
    /// both `git@github.com:...` and `https://github.com/...`.
    pub host: String,
    /// A command that prints the credentials for the issue tracker.
    ///
    /// The first element is the executable, the rest are its arguments. The
    /// output is trimmed and used as the API token. Storing credentials this
    /// way keeps them out of the configuration file.
    pub credentials_command: Option<Vec<String>>,

    /// The issue tracker to use for this remote.
    ///
    /// When unset, the tracker type is guessed from the url.
    pub issue_tracker_type: Option<IssueTrackerType>,
    /// An alternative url to use for the issue tracker API.
    ///
    /// Useful when the git remote and the tracker api live at different urls.
    pub issue_tracker_url: Option<String>,
}

/// The configuration of a single repository.
///
/// Loaded from the `.commit-lsp.toml` file in the repository root. This file
/// is optional; a missing file yields the default configuration.
#[derive(Deserialize, Debug, Clone, Default)]
pub struct Repository {
    /// The commit types allowed in this repository.
    #[serde(default)]
    pub types: Vec<CommitElementDefinition>,
    /// The scopes allowed in this repository.
    #[serde(default)]
    pub scopes: Vec<CommitElementDefinition>,

    /// How the built-in conventional commit types are combined with `types`.
    #[serde(default)]
    pub conventional_commit_types: ConventionalCommitTypes,

    /// Settings for the individual lints.
    #[serde(default)]
    pub lint: LintConfig,

    /// The issue tracker to use for this repository.
    pub issue_tracker_type: Option<IssueTrackerType>,
    /// An alternative url to use for the issue tracker API.
    pub issue_tracker_url: Option<String>,
}

/// Controls how the built-in conventional commit types are used.
///
/// The built-in types are the well known types of the
/// [conventional commits](https://www.conventionalcommits.org) convention.
#[derive(Deserialize, Debug, Clone, Copy, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ConventionalCommitTypes {
    /// Only use the built-in types if the repository defines no types at all.
    Fallback,
    /// Always use the built-in types in addition to the repository defined ones.
    #[default]
    Extend,
    /// Never use the built-in types.
    None,
}

/// The definition of a commit element.
///
/// The same type is used for commit types and for scopes. A commit type
/// additionally uses [`CommitElementDefinition::scope`] to express whether a
/// scope is expected for that type.
#[derive(Deserialize, Debug, Clone, Default)]
pub struct CommitElementDefinition {
    /// The name of the element, as it appears in the commit header.
    pub name: String,
    /// A one line description, shown as the detail of a completion item.
    pub summary: String,
    /// A longer description, shown as the documentation of a completion item.
    pub description: String,
    /// Whether a scope is required, optional or not allowed for this type.
    #[serde(default)]
    pub scope: ScopeRequirement,
}

/// Whether a scope may, must or must not be used with a commit type.
#[derive(Deserialize, Debug, Clone, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ScopeRequirement {
    /// The type must be used with a scope.
    Required,
    /// The type may be used with or without a scope.
    #[default]
    Optional,
    /// The type must not be used with a scope.
    Disallowed,
}

/// The built-in conventional commit types.
///
/// These are the well known types of the
/// [conventional commits](https://www.conventionalcommits.org) convention.
/// They are used if the `conventional_commit_types` option allows it.
///
/// All of them allow an optional scope.
pub fn conventional_commit_types() -> Vec<CommitElementDefinition> {
    vec![
        commit_type(
            "feat",
            "A new feature",
            "Commits of this type introduce new functionality.\n\
             They add something new that users of the software can benefit from.",
        ),
        commit_type(
            "fix",
            "A bugfix",
            "Commits of this type resolve bugs in existing code.\n\
             They are normally accompanied by a reference to an issue.",
        ),
        commit_type(
            "docs",
            "New or enhanced documentation",
            "Commits of this type extend or update documentation.\n\
             They generally don't change code.",
        ),
        commit_type(
            "style",
            "Formatting only changes",
            "Commits of this type only change the formatting of the code.\n\
             They don't change the behavior of the program.",
        ),
        commit_type(
            "refactor",
            "Internal code changes without direct user impact",
            "Commits of this type restructure the code without changing its behavior.\n\
             For example adding a struct or module in preparation for a new feature.",
        ),
        commit_type(
            "perf",
            "Performance improvements",
            "Commits of this type improve the performance of the code.\n\
             The observable behavior of the program stays the same.",
        ),
        commit_type(
            "test",
            "New or fixed tests",
            "Commits of this type add new tests or correct existing ones.",
        ),
        commit_type(
            "build",
            "Build system or dependency changes",
            "Commits of this type change the build system or external dependencies.\n\
             For example updating dependency versions or the build configuration.",
        ),
        commit_type(
            "ci",
            "Continuous integration changes",
            "Commits of this type change the continuous integration setup.\n\
             For example adjustments to the CI pipeline or its configuration files.",
        ),
        commit_type(
            "chore",
            "General housekeeping in the project",
            "Commits of this type are general housekeeping in the project.\n\
             For example adjustments to the tooling around it.\n\
             They don't touch the code itself.",
        ),
        commit_type(
            "revert",
            "Reverts a previous commit",
            "Commits of this type revert a previous commit.\n\
             They are used to undo changes that turned out to be unwanted.",
        ),
    ]
}

/// Create a commit type definition with an optional scope.
fn commit_type(name: &str, summary: &str, description: &str) -> CommitElementDefinition {
    CommitElementDefinition {
        name: name.to_owned(),
        summary: summary.to_owned(),
        description: description.to_owned(),
        scope: ScopeRequirement::Optional,
    }
}

/// Configuration of the individual lints.
///
/// Currently there is only the `severity` section, which controls how
/// prominent each lint is reported.
#[derive(Deserialize, Debug, Clone, Default)]
pub struct LintConfig {
    /// The severity of each lint.
    #[serde(default)]
    pub severity: LintSeverityConfig,
}

/// The severity with which a lint is reported.
///
/// Maps onto the severities defined by the LSP specification.
#[derive(Deserialize, Debug, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum CommitSeverity {
    /// The commit message is invalid.
    Error,
    /// The commit message is questionable.
    Warning,
    /// The commit message deviates from the recommended style.
    Information,
    /// The commit message could be improved.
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

/// Defines the severity configuration struct and the default severity of each lint.
macro_rules! lints {
    ($( $field:ident: $default:expr ),* $(,)?) => {
        pastey::paste! {
            /// The severity of each individual lint.
            ///
            /// Every field corresponds to one lint and holds the severity with
            /// which that lint is reported.
            #[derive(Deserialize, Debug, Clone, Copy)]
            #[allow(missing_docs)]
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
    /// Load the user configuration from the default location.
    ///
    /// A missing file is not an error; the default configuration is used
    /// instead.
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
    /// Load the repository configuration from the default location.
    ///
    /// The file is expected at `.commit-lsp.toml` in the root of the git
    /// repository. A missing file is not an error; the default configuration
    /// is used instead.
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

    /// The commit types that are in effect for this repository.
    ///
    /// This merges the built-in conventional commit types with the
    /// repository defined ones, depending on the `conventional_commit_types`
    /// setting. Types defined by the repository take precedence over the
    /// built-in ones with the same name.
    pub fn effective_types(&self) -> Vec<CommitElementDefinition> {
        match self.conventional_commit_types {
            ConventionalCommitTypes::None => self.types.clone(),
            ConventionalCommitTypes::Fallback => {
                if self.types.is_empty() {
                    conventional_commit_types()
                } else {
                    self.types.clone()
                }
            }
            ConventionalCommitTypes::Extend => {
                let mut types = self.types.clone();
                for default in conventional_commit_types() {
                    if !types.iter().any(|ty| ty.name == default.name) {
                        types.push(default);
                    }
                }
                types
            }
        }
    }
}

#[cfg(test)]
mod test {
    use super::*;

    fn repository(types: Vec<CommitElementDefinition>) -> Repository {
        Repository {
            types,
            ..Default::default()
        }
    }

    fn custom_type(name: &str) -> CommitElementDefinition {
        CommitElementDefinition {
            name: name.to_owned(),
            summary: format!("custom {name}"),
            description: format!("custom {name} description"),
            scope: ScopeRequirement::Optional,
        }
    }

    fn names(types: &[CommitElementDefinition]) -> Vec<&str> {
        types.iter().map(|ty| ty.name.as_str()).collect()
    }

    #[test]
    fn test_conventional_commit_types_default_to_extend() {
        assert_eq!(
            Repository::default().conventional_commit_types,
            ConventionalCommitTypes::Extend
        );
    }

    #[test]
    fn test_conventional_commit_types_none() {
        let config = Repository {
            conventional_commit_types: ConventionalCommitTypes::None,
            ..repository(vec![custom_type("wip")])
        };

        assert_eq!(names(&config.effective_types()), vec!["wip"]);
    }

    #[test]
    fn test_conventional_commit_types_fallback_without_configured_types() {
        let config = Repository {
            conventional_commit_types: ConventionalCommitTypes::Fallback,
            ..repository(vec![])
        };

        assert_eq!(
            names(&config.effective_types()),
            names(&conventional_commit_types())
        );
    }

    #[test]
    fn test_conventional_commit_types_fallback_with_configured_types() {
        let config = Repository {
            conventional_commit_types: ConventionalCommitTypes::Fallback,
            ..repository(vec![custom_type("wip")])
        };

        assert_eq!(names(&config.effective_types()), vec!["wip"]);
    }

    #[test]
    fn test_conventional_commit_types_extend() {
        let config = repository(vec![custom_type("wip")]);

        let types = config.effective_types();
        let effective = names(&types);

        assert_eq!(effective.first(), Some(&"wip"));
        for default in conventional_commit_types() {
            assert!(
                effective.contains(&default.name.as_str()),
                "expected '{}' to be part of the effective types",
                default.name
            );
        }
    }

    #[test]
    fn test_configured_types_override_conventional_types() {
        let mut feat = custom_type("feat");
        feat.scope = ScopeRequirement::Required;

        let config = repository(vec![feat]);

        let effective = config.effective_types();
        let feats: Vec<_> = effective.iter().filter(|ty| ty.name == "feat").collect();

        assert_eq!(feats.len(), 1, "there should be exactly one 'feat' type");
        assert_eq!(feats[0].scope, ScopeRequirement::Required);
        assert_eq!(feats[0].summary, "custom feat");
    }

    #[test]
    fn test_parse_conventional_commit_types() {
        let config: Repository = toml::from_str("conventional_commit_types = \"none\"").unwrap();
        assert_eq!(
            config.conventional_commit_types,
            ConventionalCommitTypes::None
        );

        let config: Repository =
            toml::from_str("conventional_commit_types = \"fallback\"").unwrap();
        assert_eq!(
            config.conventional_commit_types,
            ConventionalCommitTypes::Fallback
        );

        let config: Repository = toml::from_str("conventional_commit_types = \"extend\"").unwrap();
        assert_eq!(
            config.conventional_commit_types,
            ConventionalCommitTypes::Extend
        );
    }

    #[test]
    fn test_parse_without_conventional_commit_types() {
        let config: Repository = toml::from_str("").unwrap();
        assert_eq!(
            config.conventional_commit_types,
            ConventionalCommitTypes::Extend
        );
    }
}
