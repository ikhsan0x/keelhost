use serde::{Deserialize, Serialize};

use crate::{AppSlug, CoreError};

/// How dangerous a step is. Policy decides what each level requires.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskLevel {
    /// Reads only.
    Read,
    /// Reversible change scoped to one app.
    Low,
    /// Change that affects traffic or availability.
    Medium,
    /// Destructive or security-relevant (delete, restore, firewall).
    High,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ResourceRef {
    App { slug: AppSlug },
    Host,
}

/// One typed step of a plan. There is intentionally no "run shell" step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum PlanStep {
    RestartApp { app: AppSlug },
    Redeploy { app: AppSlug },
    Rollback { app: AppSlug, to_deployment: u64 },
    ApplyRoute { app: AppSlug, domains: Vec<String> },
    ScaleMemory { app: AppSlug, limit_mib: u32 },
}

impl PlanStep {
    pub fn risk(&self) -> RiskLevel {
        match self {
            PlanStep::RestartApp { .. } | PlanStep::ScaleMemory { .. } => RiskLevel::Low,
            PlanStep::Redeploy { .. } | PlanStep::ApplyRoute { .. } => RiskLevel::Medium,
            PlanStep::Rollback { .. } => RiskLevel::High,
        }
    }

    pub fn target(&self) -> ResourceRef {
        let app = match self {
            PlanStep::RestartApp { app }
            | PlanStep::Redeploy { app }
            | PlanStep::Rollback { app, .. }
            | PlanStep::ApplyRoute { app, .. }
            | PlanStep::ScaleMemory { app, .. } => app.clone(),
        };
        ResourceRef::App { slug: app }
    }
}

/// A typed plan produced by a human or by the AI layer. Plans are data:
/// they only run after approval, through the same job engine as the UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    pub summary: String,
    pub steps: Vec<PlanStep>,
}

impl Plan {
    /// Matches the per-run tool-call budget in the blueprint.
    pub const MAX_STEPS: usize = 20;

    pub fn new(summary: impl Into<String>, steps: Vec<PlanStep>) -> Result<Self, CoreError> {
        if steps.is_empty() {
            return Err(CoreError::EmptyPlan);
        }
        if steps.len() > Self::MAX_STEPS {
            return Err(CoreError::PlanTooLarge(steps.len()));
        }
        Ok(Self {
            summary: summary.into(),
            steps,
        })
    }

    /// Highest risk of any step; drives which approval is needed.
    pub fn risk(&self) -> RiskLevel {
        self.steps
            .iter()
            .map(PlanStep::risk)
            .max()
            .unwrap_or(RiskLevel::Read)
    }

    /// Sorted, de-duplicated set of resources the plan touches.
    pub fn targets(&self) -> Vec<ResourceRef> {
        let mut t: Vec<_> = self.steps.iter().map(PlanStep::target).collect();
        t.sort();
        t.dedup();
        t
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slug(s: &str) -> AppSlug {
        AppSlug::parse(s).unwrap()
    }

    #[test]
    fn plan_risk_is_max_of_steps() {
        let p = Plan::new(
            "fix blog",
            vec![
                PlanStep::RestartApp { app: slug("blog") },
                PlanStep::Rollback {
                    app: slug("blog"),
                    to_deployment: 3,
                },
            ],
        )
        .unwrap();
        assert_eq!(p.risk(), RiskLevel::High);
        assert_eq!(p.targets().len(), 1);
    }

    #[test]
    fn empty_and_oversized_plans_are_rejected() {
        assert_eq!(Plan::new("x", vec![]), Err(CoreError::EmptyPlan));
        let steps = vec![PlanStep::RestartApp { app: slug("a") }; 21];
        assert_eq!(Plan::new("x", steps), Err(CoreError::PlanTooLarge(21)));
    }
}
