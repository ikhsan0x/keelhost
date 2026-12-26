//! The host firewall, for the panel's firewall page (ADR-0022).

use std::future::Future;
use std::pin::Pin;

use kh_protocol::{
    ApplyFirewall, FirewallState, OkDetail, Operation, ReleaseSsh, SetSshGuard, SshGuardState,
    TrialRef,
};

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

/// The operations of the guard against guessed SSH passwords (ADR-0028).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SshGuardOp {
    Status,
    Set(SetSshGuard),
    Release(ReleaseSsh),
}

impl From<SshGuardOp> for Operation {
    fn from(op: SshGuardOp) -> Self {
        match op {
            SshGuardOp::Status => Operation::SshGuardStatus,
            SshGuardOp::Set(a) => Operation::SshGuardSet(a),
            SshGuardOp::Release(a) => Operation::SshGuardRelease(a),
        }
    }
}

type Answer<'a, T> = Pin<Box<dyn Future<Output = Result<T, HelperError>> + Send + 'a>>;

pub trait FirewallAccess: Send + Sync {
    fn run(&self, op: FirewallOp) -> Answer<'_, FirewallState>;
    fn guard(&self, op: SshGuardOp) -> Answer<'_, SshGuardState>;
}

impl<H: Helper> FirewallAccess for H {
    fn run(&self, op: FirewallOp) -> Answer<'_, FirewallState> {
        Box::pin(async move {
            match self.call(op.into()).await? {
                OkDetail::Firewall { state } => Ok(*state),
                _ => Err(unexpected()),
            }
        })
    }

    fn guard(&self, op: SshGuardOp) -> Answer<'_, SshGuardState> {
        Box::pin(async move {
            match self.call(op.into()).await? {
                OkDetail::SshGuard { state } => Ok(state),
                _ => Err(unexpected()),
            }
        })
    }
}

fn unexpected() -> HelperError {
    HelperError::Protocol("unexpected answer to a firewall operation".into())
}
