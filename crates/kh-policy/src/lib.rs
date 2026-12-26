//! Policy: what each risk level requires, and approvals that are bound to
//! the exact plan, user, resources and expiry they were given for.

pub mod token;

use kh_core::{Plan, ResourceRef, RiskLevel};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

/// Approvals expire 15 minutes after they are granted.
pub const APPROVAL_TTL_SECS: u64 = 15 * 60;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum PolicyError {
    #[error("approval was given for a different plan")]
    PlanMismatch,
    #[error("approval was given by a different user")]
    UserMismatch,
    #[error("approval does not cover the resources this plan touches")]
    ResourceMismatch,
    #[error("approval expired")]
    Expired,
    #[error("plan could not be canonicalized: {0}")]
    Canonicalize(String),
}

/// What a human must do before a plan of a given risk may run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalRequirement {
    None,
    /// A click in an authenticated UI session.
    Confirm,
    /// Re-authentication within the last 5 minutes.
    StepUp,
    /// A passkey assertion over the plan hash (phase 4; TOTP step-up until then).
    Passkey,
}

pub fn required_approval(risk: RiskLevel) -> ApprovalRequirement {
    match risk {
        RiskLevel::Read => ApprovalRequirement::None,
        RiskLevel::Low => ApprovalRequirement::Confirm,
        RiskLevel::Medium => ApprovalRequirement::StepUp,
        RiskLevel::High => ApprovalRequirement::Passkey,
    }
}

/// Hex SHA-256 of the plan's canonical JSON. `Plan` contains only structs,
/// enums and vectors (no maps), so serde_json output is deterministic.
pub fn plan_hash(plan: &Plan) -> Result<String, PolicyError> {
    let bytes = serde_json::to_vec(plan).map_err(|e| PolicyError::Canonicalize(e.to_string()))?;
    Ok(hex::encode(Sha256::digest(&bytes)))
}

/// A granted approval. It authorizes exactly one plan hash, for one user,
/// over one set of resources, until `expires_at`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Approval {
    pub plan_hash: String,
    pub user_id: String,
    pub resources: Vec<ResourceRef>,
    /// Unix seconds.
    pub expires_at: u64,
}

impl Approval {
    pub fn grant(plan: &Plan, user_id: &str, now: u64) -> Result<Self, PolicyError> {
        Ok(Self {
            plan_hash: plan_hash(plan)?,
            user_id: user_id.to_owned(),
            resources: plan.targets(),
            expires_at: now.saturating_add(APPROVAL_TTL_SECS),
        })
    }

    pub fn verify(&self, plan: &Plan, user_id: &str, now: u64) -> Result<(), PolicyError> {
        if now >= self.expires_at {
            return Err(PolicyError::Expired);
        }
        if self.user_id != user_id {
            return Err(PolicyError::UserMismatch);
        }
        if self.plan_hash != plan_hash(plan)? {
            return Err(PolicyError::PlanMismatch);
        }
        if self.resources != plan.targets() {
            return Err(PolicyError::ResourceMismatch);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kh_core::{AppSlug, PlanStep};

    fn plan(app: &str) -> Plan {
        Plan::new(
            "restart",
            vec![PlanStep::RestartApp {
                app: AppSlug::parse(app).unwrap(),
            }],
        )
        .unwrap()
    }

    #[test]
    fn approval_is_bound_to_plan_user_and_time() {
        let p = plan("blog");
        let a = Approval::grant(&p, "owner", 1_000).unwrap();
        assert_eq!(a.verify(&p, "owner", 1_001), Ok(()));
        assert_eq!(
            a.verify(&p, "mallory", 1_001),
            Err(PolicyError::UserMismatch)
        );
        assert_eq!(
            a.verify(&plan("shop"), "owner", 1_001),
            Err(PolicyError::PlanMismatch)
        );
        assert_eq!(
            a.verify(&p, "owner", 1_000 + APPROVAL_TTL_SECS),
            Err(PolicyError::Expired)
        );
    }

    #[test]
    fn plan_hash_is_deterministic() {
        assert_eq!(
            plan_hash(&plan("blog")).unwrap(),
            plan_hash(&plan("blog")).unwrap()
        );
        assert_ne!(
            plan_hash(&plan("blog")).unwrap(),
            plan_hash(&plan("shop")).unwrap()
        );
    }

    #[test]
    fn high_risk_requires_passkey() {
        assert_eq!(
            required_approval(RiskLevel::High),
            ApprovalRequirement::Passkey
        );
        assert_eq!(
            required_approval(RiskLevel::Read),
            ApprovalRequirement::None
        );
    }
}
