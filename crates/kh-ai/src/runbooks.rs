//! Known problems, recognised without an LLM (ADR-0004, ADR-0025).
//!
//! [`examine`] looks at a [`Snapshot`] and returns what it recognises, each
//! with advice and, where Keelhost can do it, the steps that would fix it.
//! Open alerts no runbook accounts for are listed as unexplained.

mod app;
mod host;

use std::collections::BTreeSet;

use kh_core::AppSlug;
use serde::{Deserialize, Serialize};

use crate::StepRequest;
use crate::facts::Snapshot;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Info,
    Warning,
    Critical,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Info => "info",
            Severity::Warning => "warning",
            Severity::Critical => "critical",
        }
    }
}

/// One recognised problem. The texts are ours; the only outside text they
/// quote is an error the panel already stores (a failed deploy, a probe).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    /// Stable name of the runbook, e.g. `out_of_memory`.
    pub runbook: String,
    pub severity: Severity,
    /// Absent when it is about the server itself.
    pub app: Option<AppSlug>,
    pub title: String,
    pub detail: String,
    /// What the owner can do, most useful first.
    pub advice: Vec<String>,
    /// What Keelhost could do, if the owner approves.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<StepRequest>,
}

impl Finding {
    fn new(
        runbook: &str,
        severity: Severity,
        app: Option<&AppSlug>,
        title: impl Into<String>,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            runbook: runbook.to_owned(),
            severity,
            app: app.cloned(),
            title: title.into(),
            detail: detail.into(),
            advice: Vec::new(),
            steps: Vec::new(),
        }
    }

    fn advise(mut self, line: impl Into<String>) -> Self {
        self.advice.push(line.into());
        self
    }

    fn propose(mut self, steps: Vec<StepRequest>) -> Self {
        self.steps = steps;
        self
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    /// Most severe first.
    pub findings: Vec<Finding>,
    /// Messages of open alerts that no runbook accounts for.
    pub unexplained: Vec<String>,
}

/// Collects findings and the alerts they account for.
#[derive(Default)]
struct Notes {
    findings: Vec<Finding>,
    /// `<kind>:<subject>` of alerts that a finding covers.
    covered: BTreeSet<String>,
}

impl Notes {
    fn add(&mut self, finding: Finding, subject: &str, kinds: &[&str]) {
        self.cover(subject, kinds);
        self.findings.push(finding);
    }

    fn cover(&mut self, subject: &str, kinds: &[&str]) {
        self.covered
            .extend(kinds.iter().map(|k| format!("{k}:{subject}")));
    }
}

fn in_focus(s: &Snapshot, subject: &str) -> bool {
    let app = subject.split('/').next().unwrap_or(subject);
    s.focus
        .as_ref()
        .is_none_or(|f| f.as_str() == app || subject == "host")
}

pub fn examine(s: &Snapshot) -> Report {
    let mut notes = Notes::default();
    host::examine(s, &mut notes);
    for a in &s.apps {
        if s.focus.as_ref().is_none_or(|f| *f == a.slug) {
            app::examine(s, a, &mut notes);
        }
    }
    let unexplained = s
        .alerts
        .iter()
        .filter(|a| a.open && in_focus(s, &a.subject))
        .filter(|a| !notes.covered.contains(&format!("{}:{}", a.kind, a.subject)))
        .map(|a| a.message.clone())
        .collect();
    notes
        .findings
        .sort_by_key(|f| std::cmp::Reverse(f.severity));
    Report {
        findings: notes.findings,
        unexplained,
    }
}

#[cfg(test)]
mod tests;
