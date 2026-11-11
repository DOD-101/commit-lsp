//! The core analysis of commit messages.
//!
//! [`State`] holds the text of a commit message together with the
//! configuration of the repository. It parses the header line and derives
//! diagnostics, completions and hover information from it.
//!
//! This module is deliberately free of any LSP transport concerns. The
//! [`crate::lsp`] module translates the results into protocol messages.

use std::fmt::Display;

use tower_lsp::lsp_types::{self, DiagnosticSeverity, Position, Range};
use tracing::info;

use crate::{
    config::{self, CommitElementDefinition, ScopeRequirement},
    regex,
};

/// The state of a commit message being edited.
///
/// Holds the text of the document and the configuration it is checked against.
/// The text is split into lines and the header line is parsed eagerly, so that
/// later queries do not have to parse it again.
pub struct State {
    /// The configuration of the repository the commit belongs to.
    config: config::Repository,
    /// The lines of the commit message.
    lines: Vec<String>,
    /// The parsed header line, if the first line could be parsed.
    header: Option<ParsedHeader>,
}

/// The parsed representation of the header line of a commit message.
struct ParsedHeader {
    /// The commit type, e.g. `feat`.
    ty: String,
    /// The scope of the commit, if present.
    scope: Option<String>,
    // is_breaking: bool,
    /// The range of the commit type in the document.
    ty_range: Range,
    /// The range of the scope in the document, if present.
    scope_range: Option<Range>,
}

impl State {
    /// Create a new state for the given repository configuration.
    ///
    /// The built-in conventional commit types are merged into the configured
    /// ones according to the `conventional_commit_types` setting.
    pub fn new(mut config: config::Repository) -> Self {
        // Merge the built-in conventional commit types into the configured ones.
        config.types = config.effective_types();

        Self {
            config,
            lines: Vec::new(),
            header: None,
        }
    }

    /// Replace the text of the document and re-parse the header.
    ///
    /// This is called on every change reported by the editor.
    pub fn update_text(&mut self, new_text: &str) {
        self.lines = new_text.lines().map(ToOwned::to_owned).collect();

        self.header = None;
        if let Some(header_line) = self.lines.first()
            && let Some((ty, scope, _breaking)) = parse_header(header_line)
        {
            let ty_range = self.partial_line(0, substr_offset(header_line, ty));
            let scope_range =
                scope.map(|txt| self.partial_line(0, substr_offset(header_line, txt)));

            self.header = Some(ParsedHeader {
                ty: ty.to_owned(),
                scope: scope.map(ToOwned::to_owned),
                // is_breaking: breaking,
                ty_range,
                scope_range,
            });
        }
    }

    /// Compute all diagnostics for the current text.
    ///
    /// Checks the format of the header, whether the commit type and scope are
    /// known, whether a required scope is missing and whether the second line
    /// is empty.
    pub fn all_diagnostics(&self) -> Vec<Diagnostic> {
        let mut diagnostics = Vec::new();
        let severity = &self.config.lint.severity;

        if self.lines.is_empty() {
            return diagnostics;
        }

        if let Some(header) = &self.header {
            let type_known = self.config.types.iter().any(|t| t.name == header.ty);
            if !type_known {
                let sev = severity.unknown_type.into();
                let allowed: Vec<_> = self.config.types.iter().map(|t| t.name.as_str()).collect();
                let msg = if allowed.is_empty() {
                    format!("Unknown type '{}'", header.ty)
                } else {
                    format!(
                        "Unknown type '{}'. Allowed: {}",
                        header.ty,
                        allowed.join(", ")
                    )
                };
                diagnostics.push(Diagnostic::with_severity(header.ty_range, msg, sev));
            } else {
                let type_def = self.config.types.iter().find(|t| t.name == header.ty);
                if let Some(type_def) = type_def
                    && type_def.scope == ScopeRequirement::Required
                    && header.scope.is_none()
                {
                    let sev = severity.missing_scope.into();
                    diagnostics.push(Diagnostic::with_severity(
                        header.ty_range,
                        format!("Scope is required for type '{}'", header.ty),
                        sev,
                    ));
                }
            }

            if let (Some(scope_name), Some(scope_range)) = (&header.scope, &header.scope_range) {
                let scope_known = self.config.scopes.iter().any(|s| s.name == *scope_name);
                if !scope_known {
                    let sev = severity.unknown_scope.into();
                    let allowed: Vec<_> =
                        self.config.scopes.iter().map(|s| s.name.as_str()).collect();
                    let msg = if allowed.is_empty() {
                        format!("Unknown scope '{scope_name}'")
                    } else {
                        format!(
                            "Unknown scope '{scope_name}'. Allowed: {}",
                            allowed.join(", ")
                        )
                    };
                    diagnostics.push(Diagnostic::with_severity(*scope_range, msg, sev));
                }
            }
        } else {
            let sev = severity.malformed_header.into();
            diagnostics.push(Diagnostic::with_severity(
                self.full_line(0),
                "Line 1 does not match conventional commit format (expected 'type(scope): subject')",
                sev,
            ));
        }

        if self.lines.len() > 1 && !self.lines[1].is_empty() && !self.lines[1].starts_with('#') {
            diagnostics.push(Diagnostic::new(
                self.full_line(1),
                "The second line should be empty!",
            ));
        }

        diagnostics
    }

    /// Look at the given position in the text and return the element there.
    /// Returns `None` for out of bounds accesses and if there is nothing special there.
    pub fn lookup(&self, pos: Position) -> Option<Item> {
        let cursor = pos.character as usize;
        let line = self.lines.get(pos.line as usize)?;

        // find word under cursor
        let start = line[..cursor]
            .rfind(|c: char| !c.is_alphanumeric() && c != '#')
            .map(|i| i + 1)
            .unwrap_or(0);

        let end = line[cursor..]
            .find(|c: char| !c.is_alphanumeric() && c != '#')
            .map(|i| i + cursor)
            .unwrap_or(line.len());

        if start == end {
            return None;
        }

        let range = self.partial_line(pos.line, start..end);
        let text = self.get_text(range);
        info!(text, "Found word under cursor");

        let kind = {
            let ticket_regex = regex!(r"#([0-9]+)");
            if let Some(caps) = ticket_regex.captures(&text) {
                let Ok(id) = caps
                    .get(1)
                    .expect("There should be one capture")
                    .as_str()
                    .parse()
                else {
                    return None;
                };
                ItemKind::Ref(id)
            } else if let Some(header) = &self.header {
                if range == header.ty_range {
                    ItemKind::Ty
                } else if Some(range) == header.scope_range {
                    ItemKind::Scope
                } else {
                    // TODO(texel, 2024-05-19): determine other types
                    return None;
                }
            } else {
                return None;
            }
        };

        Some(Item { kind, text, range })
    }

    /// Get the character at `pos` in the document
    pub fn get_char(&self, pos: Position) -> Option<char> {
        let line = self.lines.get(pos.line as usize)?;

        line.chars().nth(pos.character as usize)
    }

    /// Get the definition of the commit type used in the header.
    ///
    /// Returns `None` if the header could not be parsed or the type is
    /// unknown.
    pub fn commit_type_info(&self) -> Option<CommitElementDefinition> {
        let header = self.header.as_ref()?;
        self.config
            .types
            .iter()
            .find(|t| t.name == header.ty)
            .cloned()
    }

    /// Get the definition of the scope used in the header.
    ///
    /// Returns `None` if the header has no scope or the scope is unknown.
    pub fn commit_scope_info(&self) -> Option<CommitElementDefinition> {
        let header = self.header.as_ref()?;
        let scope = header.scope.as_ref()?;
        self.config
            .scopes
            .iter()
            .find(|t| t.name == *scope)
            .cloned()
    }

    /// Get all commit types that can be completed.
    ///
    /// This includes the built-in conventional commit types, unless they were
    /// disabled in the configuration.
    pub fn get_commit_types(&self) -> &[CommitElementDefinition] {
        &self.config.types
    }

    /// Get all scopes that can be completed.
    pub fn get_commit_scopes(&self) -> &[CommitElementDefinition] {
        &self.config.scopes
    }

    /// The range covering the whole line with the given index.
    fn full_line(&self, idx: u32) -> Range {
        Range::new(
            Position::new(idx, 0),
            Position::new(idx, self.lines[idx as usize].len() as u32),
        )
    }

    /// The range covering the given character range within a line.
    fn partial_line(&self, line: u32, range: std::ops::Range<usize>) -> Range {
        Range::new(
            Position::new(line, range.start as u32),
            Position::new(line, range.end as u32),
        )
    }

    /// Returns the commit text inside the given range.
    fn get_text(&self, range: Range) -> String {
        // range.end.line is inclusive
        let line_range = (range.start.line as usize)..=(range.end.line as usize);

        let lines = &self.lines[line_range];

        // count bytes preceding the last line, taking newlines into account
        let offset: usize = lines
            .iter()
            .take(lines.len() - 1) // do not count line containing "range.end"
            .map(|l| l.len() + 1) // + 1 for the newlines we will add
            .sum();

        let text = lines.join("\n");

        let char_range = (range.start.character as usize)..(range.end.character as usize + offset);

        text[char_range].to_owned()
    }
}

/// Parse the header line of a commit message.
///
/// Expects the conventional commit format `type(scope)!: subject`.
/// Returns the commit type, the optional scope and whether the change is
/// marked as breaking. Returns `None` if the line does not match.
fn parse_header(first_line: &str) -> Option<(&str, Option<&str>, bool)> {
    let header_format =
        regex!(r#"(?P<ty>[a-z]+)(?:\((?P<scope>[^)]+)\))?(?P<breaking>!)?: (?P<subject>.*)$"#);

    let captures = header_format.captures(first_line)?;

    let ty = captures.name("ty")?.as_str();
    let scope = captures.name("scope").map(|m| m.as_str());
    let breaking = captures.name("breaking").is_some();

    Some((ty, scope, breaking))
}

/// Returns the offset of a string slice in another string slice.
/// The second slice **MUST** point into part of the first.
fn substr_offset<'needle, 'haystack: 'needle>(
    container: &'haystack str,
    contained: &'needle str,
) -> std::ops::Range<usize> {
    let delta = unsafe { contained.as_ptr().offset_from(container.as_ptr()) };
    assert!(delta >= 0);

    let delta = delta as usize;
    assert!(delta + contained.len() <= container.len());

    delta..delta + contained.len()
}

/// A problem found in a commit message.
///
/// Wraps an LSP diagnostic, so that the severity and the source are set
/// consistently for all diagnostics.
#[derive(Debug)]
pub struct Diagnostic {
    /// Inner wrapped type
    inner: lsp_types::Diagnostic,
}

impl Diagnostic {
    /// Create a diagnostic without an explicit severity.
    pub fn new(range: Range, message: impl ToString) -> Self {
        Self {
            inner: lsp_types::Diagnostic {
                range,
                severity: None,
                code: None,
                code_description: None,
                source: Some("commit-lsp".to_owned()),
                message: message.to_string(),
                related_information: None,
                tags: None,
                data: None,
            },
        }
    }

    /// Create a diagnostic with the given severity.
    pub fn with_severity(
        range: Range,
        message: impl ToString,
        severity: DiagnosticSeverity,
    ) -> Self {
        Self {
            inner: lsp_types::Diagnostic {
                range,
                severity: Some(severity),
                code: None,
                code_description: None,
                source: Some("commit-lsp".to_owned()),
                message: message.to_string(),
                related_information: None,
                tags: None,
                data: None,
            },
        }
    }
}

impl From<Diagnostic> for lsp_types::Diagnostic {
    fn from(value: Diagnostic) -> Self {
        value.inner
    }
}

impl Display for Diagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let line = self.inner.range.start.line + 1;
        let col = self.inner.range.start.character + 1;
        let msg = &self.inner.message;
        write!(f, "[{line}:{col}] {msg}")
    }
}

/// An element of interest in the commit text.
///
/// Produced by [`State::lookup`], which determines what is under the cursor.
pub struct Item {
    /// What kind of element this is.
    pub kind: ItemKind,
    /// The text of the element.
    pub text: String,
    /// The range of the element in the document.
    pub range: Range,
}

/// An item of interest in the commit text.
pub enum ItemKind {
    /// The commit type (e.g. `feat`, `fix`)
    Ty,
    /// The commit scope
    Scope,
    /// A reference to a ticket/issue/etc.
    ///
    /// The contained number is the id of the ticket in the issue tracker.
    Ref(u64),
}

#[cfg(test)]
mod test {
    use super::*;

    /// Parse a text example with embedded range markers.
    ///
    /// `|>` will mark the start of the range and `<|` marks the end.
    ///
    /// Example input string:
    /// ```gitcommit
    /// The range |>is this part<| of the text.
    /// ```
    fn text_with_range(text: &str) -> (String, Range) {
        let mut iter = text
            .lines()
            .enumerate()
            .filter(|(_, l)| l.contains("|>") || l.contains("<|"));

        let (mut idx, mut line) = iter.next().unwrap();
        let begin = {
            let char = line.find("|>").unwrap();
            Position::new(idx as u32, char as u32)
        };

        let end = {
            let single_line = line.contains("<|");
            if !single_line {
                (idx, line) = iter.next().unwrap();
            }

            let mut char = line.find("<|").unwrap();

            if single_line {
                // skip the `|>` that precedes us in single line mode
                char -= 2;
            }
            Position::new(idx as u32, char as u32)
        };

        assert_eq!(iter.next(), None);

        (
            text.replace("|>", "").replace("<|", ""),
            Range::new(begin, end),
        )
    }

    fn example(text: &str) -> (State, Range) {
        let (text, range) = text_with_range(text);
        let mut state = State::new(Default::default());
        state.update_text(&text);
        (state, range)
    }

    #[test]
    fn test_get_text_single_line() {
        let (state, range) = example("this |>is a<| test");

        assert_eq!(state.get_text(range), "is a");
    }

    #[test]
    fn test_get_text_full_single_line() {
        let (state, range) = example("|>this is a test<|");

        assert_eq!(state.get_text(range), "this is a test");
    }

    #[test]
    fn test_get_text_full_empty_range() {
        let (state, range) = example("this is|><| a test");

        assert_eq!(state.get_text(range), "");
    }

    #[test]
    fn test_get_text_multi_line() {
        let (state, range) = example("this is a |>test\nover two<| lines");

        assert_eq!(state.get_text(range), "test\nover two");
    }

    #[test]
    fn test_parse_header_with_scope() {
        let example = "feat(lsp): implement the thing";

        let (ty, scope, breaking) = parse_header(example).unwrap();

        assert_eq!(ty, "feat");
        assert_eq!(scope, Some("lsp"));
        assert!(!breaking);
    }

    #[test]
    fn test_parse_header_without_scope() {
        let example = "feat: implement the thing";

        let (ty, scope, breaking) = parse_header(example).unwrap();

        assert_eq!(ty, "feat");
        assert_eq!(scope, None);
        assert!(!breaking);
    }

    #[test]
    fn test_parse_header_with_scope_and_breaking_change() {
        let example = "feat(lsp)!: implement the thing";

        let (ty, scope, breaking) = parse_header(example).unwrap();

        assert_eq!(ty, "feat");
        assert_eq!(scope, Some("lsp"));
        assert!(breaking);
    }

    #[test]
    fn test_substring_offset_works() {
        let outer = "Hello World!";
        let inner = &outer[6..];

        assert_eq!(substr_offset(outer, inner), 6..12);
    }

    fn make_type(name: &str) -> CommitElementDefinition {
        CommitElementDefinition {
            name: name.to_owned(),
            summary: String::new(),
            description: String::new(),
            scope: ScopeRequirement::default(),
        }
    }

    fn make_type_with_scope(name: &str, scope: ScopeRequirement) -> CommitElementDefinition {
        CommitElementDefinition {
            name: name.to_owned(),
            summary: String::new(),
            description: String::new(),
            scope,
        }
    }

    fn make_scope(name: &str) -> CommitElementDefinition {
        CommitElementDefinition {
            name: name.to_owned(),
            summary: String::new(),
            description: String::new(),
            scope: ScopeRequirement::default(),
        }
    }

    fn state_with_config(text: &str, config: config::Repository) -> State {
        let mut state = State::new(config);
        state.update_text(text);
        state
    }

    #[test]
    fn test_diagnostic_malformed_header() {
        let config = config::Repository {
            types: vec![make_type("feat")],
            lint: config::LintConfig {
                severity: config::LintSeverityConfig {
                    malformed_header: config::CommitSeverity::Warning,
                    ..Default::default()
                },
            },
            ..Default::default()
        };
        let state = state_with_config("not a commit header", config);
        let diags = state.all_diagnostics();

        assert_eq!(diags.len(), 1);
        assert!(
            diags[0]
                .inner
                .message
                .contains("conventional commit format")
        );
        assert_eq!(diags[0].inner.severity, Some(DiagnosticSeverity::WARNING));
        assert_eq!(diags[0].inner.source.as_deref(), Some("commit-lsp"));
    }

    #[test]
    fn test_diagnostic_unknown_type() {
        let config = config::Repository {
            types: vec![make_type("feat"), make_type("fix")],
            conventional_commit_types: config::ConventionalCommitTypes::None,
            lint: config::LintConfig {
                severity: config::LintSeverityConfig {
                    unknown_type: config::CommitSeverity::Error,
                    ..Default::default()
                },
            },
            ..Default::default()
        };
        let state = state_with_config("perf: optimize stuff", config);
        let diags = state.all_diagnostics();

        let unknown = diags
            .iter()
            .find(|d| d.inner.message.contains("Unknown type"))
            .expect("should have unknown type diagnostic");

        assert!(unknown.inner.message.contains("'perf'"));
        assert!(unknown.inner.message.contains("feat, fix"));
        assert_eq!(unknown.inner.severity, Some(DiagnosticSeverity::ERROR));
    }

    #[test]
    fn test_diagnostic_unknown_type_with_conventional_types_disabled() {
        let config = config::Repository {
            conventional_commit_types: config::ConventionalCommitTypes::None,
            ..Default::default()
        };
        let state = state_with_config("feat: new feature", config);
        let diags = state.all_diagnostics();

        let unknown = diags
            .iter()
            .find(|d| d.inner.message.contains("Unknown type"))
            .expect("should have unknown type diagnostic when no types configured");

        assert!(unknown.inner.message.contains("'feat'"));
        assert!(!unknown.inner.message.contains("Allowed:"));
    }

    #[test]
    fn test_diagnostic_no_unknown_type_for_conventional_types() {
        let state = state_with_config("feat: new feature", Default::default());
        let diags = state.all_diagnostics();

        assert!(
            !diags
                .iter()
                .any(|d| d.inner.message.contains("Unknown type")),
            "conventional types should be known by default: {:?}",
            diags
        );
    }

    #[test]
    fn test_conventional_types_are_available_for_completion() {
        let state = state_with_config("", Default::default());

        let types = state.get_commit_types();
        let names: Vec<_> = types.iter().map(|ty| ty.name.as_str()).collect();

        for expected in ["feat", "fix", "docs", "chore", "revert"] {
            assert!(
                names.contains(&expected),
                "expected '{expected}' to be available: {names:?}"
            );
        }
    }

    #[test]
    fn test_configured_type_overrides_conventional_type() {
        let mut feat = make_type_with_scope("feat", ScopeRequirement::Required);
        feat.summary = "custom feat".to_owned();

        let config = config::Repository {
            types: vec![feat],
            ..Default::default()
        };
        let state = state_with_config("feat: new feature", config);

        let types = state.get_commit_types();
        let feats: Vec<_> = types.iter().filter(|ty| ty.name == "feat").collect();

        assert_eq!(feats.len(), 1, "there should be exactly one 'feat' type");
        assert_eq!(feats[0].summary, "custom feat");
        assert_eq!(feats[0].scope, ScopeRequirement::Required);
    }

    #[test]
    fn test_diagnostic_missing_scope_required() {
        let config = config::Repository {
            types: vec![make_type_with_scope("feat", ScopeRequirement::Required)],
            scopes: vec![make_scope("lsp")],
            lint: config::LintConfig {
                severity: config::LintSeverityConfig {
                    missing_scope: config::CommitSeverity::Error,
                    ..Default::default()
                },
            },
            ..Default::default()
        };
        let state = state_with_config("feat: new feature", config);
        let diags = state.all_diagnostics();

        let missing = diags
            .iter()
            .find(|d| d.inner.message.contains("Scope is required"))
            .expect("should have missing scope diagnostic");

        assert!(missing.inner.message.contains("'feat'"));
        assert_eq!(missing.inner.severity, Some(DiagnosticSeverity::ERROR));
    }

    #[test]
    fn test_diagnostic_no_missing_scope_when_present() {
        let config = config::Repository {
            types: vec![make_type_with_scope("feat", ScopeRequirement::Required)],
            scopes: vec![make_scope("lsp")],
            ..Default::default()
        };
        let state = state_with_config("feat(lsp): new feature", config);
        let diags = state.all_diagnostics();

        assert!(
            !diags
                .iter()
                .any(|d| d.inner.message.contains("Scope is required")),
            "should not have missing scope diagnostic when scope is present"
        );
    }

    #[test]
    fn test_diagnostic_no_missing_scope_when_optional() {
        let config = config::Repository {
            types: vec![make_type_with_scope("feat", ScopeRequirement::Optional)],
            scopes: vec![make_scope("lsp")],
            ..Default::default()
        };
        let state = state_with_config("feat: new feature", config);
        let diags = state.all_diagnostics();

        assert!(
            !diags
                .iter()
                .any(|d| d.inner.message.contains("Scope is required")),
            "should not have missing scope diagnostic when scope is optional"
        );
    }

    #[test]
    fn test_diagnostic_unknown_scope() {
        let config = config::Repository {
            types: vec![make_type("feat")],
            scopes: vec![make_scope("lsp"), make_scope("devops")],
            ..Default::default()
        };
        let state = state_with_config("feat(unknown): new feature", config);
        let diags = state.all_diagnostics();

        let unknown = diags
            .iter()
            .find(|d| d.inner.message.contains("Unknown scope"))
            .expect("should have unknown scope diagnostic");

        assert!(unknown.inner.message.contains("'unknown'"));
        assert!(unknown.inner.message.contains("lsp, devops"));
        assert_eq!(unknown.inner.severity, Some(DiagnosticSeverity::WARNING));
    }

    #[test]
    fn test_diagnostic_no_unknown_scope_when_valid() {
        let config = config::Repository {
            types: vec![make_type("feat")],
            scopes: vec![make_scope("lsp")],
            ..Default::default()
        };
        let state = state_with_config("feat(lsp): new feature", config);
        let diags = state.all_diagnostics();

        assert!(
            !diags
                .iter()
                .any(|d| d.inner.message.contains("Unknown scope")),
            "should not have unknown scope diagnostic for valid scope"
        );
    }

    #[test]
    fn test_diagnostic_severity_override() {
        let config = config::Repository {
            types: vec![make_type("feat")],
            lint: config::LintConfig {
                severity: config::LintSeverityConfig {
                    malformed_header: config::CommitSeverity::Error,
                    ..Default::default()
                },
            },
            ..Default::default()
        };
        let state = state_with_config("bad header", config);
        let diags = state.all_diagnostics();

        let malformed = diags.first().unwrap();
        assert_eq!(malformed.inner.severity, Some(DiagnosticSeverity::ERROR));
    }

    #[test]
    fn test_diagnostic_second_line_not_empty() {
        let state = state_with_config("feat(lsp): thing\nstuff here", Default::default());
        let diags = state.all_diagnostics();

        let second_line = diags
            .iter()
            .find(|d| d.inner.message.contains("second line"))
            .expect("should have second line diagnostic");

        assert_eq!(second_line.inner.range.start.line, 1);
    }

    #[test]
    fn test_no_diagnostics_for_valid_commit() {
        let config = config::Repository {
            types: vec![make_type("feat")],
            scopes: vec![make_scope("lsp")],
            ..Default::default()
        };
        let state = state_with_config("feat(lsp): implement the thing", config);
        let diags = state.all_diagnostics();

        assert!(
            diags.is_empty(),
            "valid commit should have no diagnostics: {:?}",
            diags
        );
    }

    #[test]
    fn test_no_diagnostics_for_empty_document() {
        let state = state_with_config("", Default::default());
        let diags = state.all_diagnostics();

        assert!(diags.is_empty());
    }
}
