# Changelog
All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/).

## Unreleased

### Added
- *config*: Add `conventional_commit_types` option to control the usage of the
  built-in conventional commit types.

### Fixed
- *lint*: The `missing_scope` lint is no longer reported
  when the commit message actually contains a scope.

## [0.2.1] - 2026-01-16

### Added
- Support for installation via homebrew (Thanks to @smartinellimarco)

## [0.2.0] - 2025-07-08

### Added
- *lsp*: Support for github authentication (Thanks to @forviall)

### Changed
- Improved robustness of commit-lsp,
  if a request fails then this will no longer crash the program.
- Support for worktrees and git-revise
- Support issue references in the subject line
- *config*: Commit scopes and types now default to empty.


## [0.1.0] - 2025-03-27

### Added
- Initial version
