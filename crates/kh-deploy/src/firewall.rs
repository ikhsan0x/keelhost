//! The host firewall, for the panel's firewall page (ADR-0022).

use std::future::Future;
use std::pin::Pin;

use kh_protocol::{ApplyFirewall, FirewallState, OkDetail, Operation, TrialRef};

use crate::{Helper, HelperError};

/// The firewall operations. The API gets these and not a whole [`Helper`],
/// so it still cannot reach Docker or Caddy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FirewallOp {
    Status,
    Apply(ApplyFirewall),
    Confirm(TrialRef),
    Revert(TrialRef),
}

impl From<FirewallOp> for Operation {
    fn from(op: FirewallOp) -> Self {
        match op {
            FirewallOp::Status => Operation::FirewallStatus,
            FirewallOp::Apply(a) => Operation::FirewallApply(a),
            FirewallOp::Confirm(a) => Operation::FirewallConfirm(a),
            FirewallOp::Revert(a) => Operation::FirewallRevert(a),
        }
    }
}

pub type FirewallResult = Result<FirewallState, HelperError>;

pub trait FirewallAccess: Send + Sync {
    fn run(&self, op: FirewallOp) -> Pin<Box<dyn Future<Output = FirewallResult> + Send + '_>>;
}

impl<H: Helper> FirewallAccess for H {
    fn run(&self, op: FirewallOp) -> Pin<Box<dyn Future<Output = FirewallResult> + Send + '_>> {
        Box::pin(async move {
            match self.call(op.into()).await? {
                OkDetail::Firewall { state } => Ok(*state),
                _ => Err(HelperError::Protocol(
                    "unexpected answer to a firewall operation".into(),
                )),
            }
        })
    }
}
