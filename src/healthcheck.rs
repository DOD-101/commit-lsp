//! Functionality to check whether the environment is sane and reporting this to the user.
//!
//! Checks are grouped into a context, e.g. "User Configuration". Every check
//! within a context reports a [`ComponentState`], which describes whether the
//! check succeeded and optionally carries a detail message.
//!
//! A report can be silenced. This is used by the normal server run, where the
//! checks are performed as a side effect but should not be printed.

use std::{error::Error, fmt::Display};

use colored::Colorize as _;

/// Collects the results of environment checks and prints them.
///
/// The report is organised in contexts. Each context groups the checks that
/// belong to one part of the setup, e.g. the configuration files.
pub struct HealthReport {
    /// The name of the current context.
    context: String,
    /// Whether the report should stay silent.
    is_silent: bool,
}

impl HealthReport {
    /// Create a report that prints its results.
    pub fn new(ctx: impl Into<String>) -> Self {
        Self {
            context: ctx.into(),
            is_silent: false,
        }
    }

    /// Create a report that discards its results.
    ///
    /// Used where checks are performed only for their side effects, e.g. while
    /// starting the language server.
    pub fn silent() -> Self {
        Self {
            context: String::new(),
            is_silent: true,
        }
    }

    /// Set the context of the following checks and print a header for it.
    pub fn set_context(&mut self, ctx: impl Into<String>) {
        self.context = ctx.into();

        if self.is_silent {
            return;
        }

        let len = self.context.len() + 2;

        let padding = "-".repeat((80 - len) / 2);

        println!("\n{} {} {}", padding, self.context.bold(), padding);
    }

    /// Report the result of a check.
    pub fn report(&mut self, name: impl Into<String>, state: ComponentState) {
        if self.is_silent {
            return;
        }

        print!("- {}: ", name.into());
        match state {
            ComponentState::Ok(None) => println!("{}", "OK".green()),
            ComponentState::Ok(Some(txt)) => println!("{}({})", "OK".green(), txt.bright_cyan()),
            ComponentState::Info(txt) => println!("{}\n    {}", "INFO".blue(), txt),
            ComponentState::Warning(txt) => println!("{}\n    {}", "WARNING".yellow(), txt),
            ComponentState::Error(txt) => println!("{}\n    {}", "ERROR".red(), txt),
        }
    }

    /// Start a check and return the handle to complete it.
    ///
    /// The returned handle borrows the report, so the report cannot be used
    /// until the check is completed.
    pub fn start(&mut self, name: impl Into<String>) -> OngoingReport<'_> {
        OngoingReport {
            health: self,
            component: name.into(),
        }
    }
}

/// The outcome of a single check.
pub enum ComponentState {
    /// The check succeeded, optionally with a detail message.
    Ok(Option<String>),
    /// The check succeeded, but the result is noteworthy.
    Info(String),
    /// The check succeeded, but something is not as expected.
    Warning(String),
    /// The check failed.
    Error(String),
}

/// Extension trait to report the result of a fallible operation.
///
/// The result is passed through unchanged, so that the operation can still be
/// used afterwards.
pub trait ResultExt: Sized {
    /// Report this result and return it unchanged.
    fn report(self, report: &mut HealthReport, name: impl Into<String>) -> Self {
        let check = report.start(name);

        self.finish_check(check)
    }

    /// Complete the given check with the outcome of this result.
    fn finish_check(self, check: OngoingReport<'_>) -> Self;
}

impl<V, E> ResultExt for Result<V, E>
where
    E: Error,
{
    fn finish_check(self, check: OngoingReport<'_>) -> Self {
        match &self {
            Ok(_) => check.ok(),
            Err(e) => check.error(e.to_string()),
        }
        self
    }
}

impl<T> ResultExt for Option<T> {
    fn finish_check(self, check: OngoingReport<'_>) -> Self {
        match &self {
            Some(_) => check.ok(),
            None => check.error(""),
        }

        self
    }
}

/// Extension trait to report the result of an optional value.
///
/// The value is passed through unchanged, so that it can still be used
/// afterwards.
pub trait OptionExt: Sized {
    /// Report this value and return it unchanged.
    fn report_with_some(self, report: &mut HealthReport, name: impl Into<String>) -> Self;
}

impl<T: Display> OptionExt for Option<T> {
    fn report_with_some(self, report: &mut HealthReport, name: impl Into<String>) -> Self {
        let check = report.start(name);
        match &self {
            Some(item) => check.ok_with(item.to_string()),
            None => check.error(""),
        }

        self
    }
}

/// A check that has been started but not yet completed.
///
/// Dropping this without completing it means the check produces no output.
#[must_use]
pub struct OngoingReport<'a> {
    /// The report the check belongs to.
    health: &'a mut HealthReport,
    /// The name of the check.
    component: String,
}

impl OngoingReport<'_> {
    /// Complete the check with the given state.
    pub fn complete(self, state: ComponentState) {
        self.health.report(self.component, state);
    }

    /// Complete the check as successful.
    pub fn ok(self) {
        self.health.report(self.component, ComponentState::Ok(None));
    }

    /// Complete the check as successful, with a detail message.
    pub fn ok_with(self, txt: impl Into<String>) {
        self.health
            .report(self.component, ComponentState::Ok(Some(txt.into())));
    }

    /// Complete the check as informational.
    pub fn info(self, txt: impl Into<String>) {
        self.health
            .report(self.component, ComponentState::Info(txt.into()));
    }

    /// Complete the check with a warning.
    pub fn warn(self, txt: impl Into<String>) {
        self.health
            .report(self.component, ComponentState::Warning(txt.into()));
    }

    /// Complete the check as failed.
    pub fn error(self, txt: impl Into<String>) {
        self.health
            .report(self.component, ComponentState::Error(txt.into()));
    }
}
