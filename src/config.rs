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
    pub conventional_commit_types: ConventionalCommitTypes,

    #[serde(default)]
    pub lint: LintConfig,

    pub issue_tracker_type: Option<IssueTrackerType>,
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

/// The built-in conventional commit types.
///
/// These are the well known types of the
/// [conventional commits](https://www.conventionalcommits.org) convention.
/// They are used if the `conventional_commit_types` option allows it.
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
