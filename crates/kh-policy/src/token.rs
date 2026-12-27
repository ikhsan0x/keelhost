//! What an API token may do (ADR-0034). A token never stands in for a fresh
//! second factor: its rights were chosen with one when it was made, and
//! actions of high risk stay closed to every token.

use std::collections::BTreeSet;

use kh_core::RiskLevel;
use thiserror::Error;

use crate::{ApprovalRequirement, required_approval};

/// One thing a token can be allowed to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TokenRight {
    /// See apps, deployments, jobs, metrics and alerts.
    Read,
    /// Read what apps, builds and tasks print.
    Logs,
    /// Deploy an app from its saved source, and roll back.
    Deploy,
    /// Stop, start and restart apps; run a schedule or a backup now.
    Operate,
    /// Create apps and change their settings. Enough to run any program as
    /// the app, with its data.
    Configure,
    /// Read and change files in volumes; make and download dumps.
    Data,
}

impl TokenRight {
    pub const ALL: [TokenRight; 6] = [
        TokenRight::Read,
        TokenRight::Logs,
        TokenRight::Deploy,
        TokenRight::Operate,
        TokenRight::Configure,
        TokenRight::Data,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            TokenRight::Read => "read",
            TokenRight::Logs => "logs",
            TokenRight::Deploy => "deploy",
            TokenRight::Operate => "operate",
            TokenRight::Configure => "configure",
            TokenRight::Data => "data",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.as_str() == s)
    }
}

/// What a request reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target<'a> {
    /// One app.
    App(&'a str),
    /// The whole server, or something every app shares.
    Server,
    /// A list that is cut down to the apps of the token.
    Listed,
}

/// Why a token may not do something.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum TokenDenied {
    #[error("this token does not have the right `{}`", .0.as_str())]
    MissingRight(TokenRight),
    #[error("this token is not for this app")]
    OtherApp,
    #[error("this needs a token for all apps")]
    NeedsAllApps,
    #[error("API tokens cannot do this; use the panel in a browser")]
    NotForTokens,
}

/// The rights of one token, and the apps they are for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenGrant {
    pub rights: BTreeSet<TokenRight>,
    /// `None` is every app, also ones that do not exist yet.
    pub apps: Option<BTreeSet<String>>,
}

impl TokenGrant {
    /// Checks a request that needs `right`, or none in particular.
    pub fn check(&self, right: Option<TokenRight>, target: Target<'_>) -> Result<(), TokenDenied> {
        if let Some(right) = right
            && !self.rights.contains(&right)
        {
            return Err(TokenDenied::MissingRight(right));
        }
        match target {
            Target::App(app) if !self.covers(app) => Err(TokenDenied::OtherApp),
            Target::Server if self.apps.is_some() => Err(TokenDenied::NeedsAllApps),
            _ => Ok(()),
        }
    }

    /// Whether the token is for this app.
    pub fn covers(&self, app: &str) -> bool {
        self.apps.as_ref().is_none_or(|apps| apps.contains(app))
    }
}

/// Checks a request's risk level. The second lock after the list of open
/// endpoints: what needs a passkey in the browser is refused even if its
/// endpoint were opened by mistake.
pub fn token_may(risk: RiskLevel) -> Result<(), TokenDenied> {
    match required_approval(risk) {
        ApprovalRequirement::None | ApprovalRequirement::Confirm | ApprovalRequirement::StepUp => {
            Ok(())
        }
        ApprovalRequirement::Passkey => Err(TokenDenied::NotForTokens),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grant(rights: &[TokenRight], apps: Option<&[&str]>) -> TokenGrant {
        TokenGrant {
            rights: rights.iter().copied().collect(),
            apps: apps.map(|a| a.iter().map(|s| (*s).to_owned()).collect()),
        }
    }

    #[test]
    fn a_right_covers_only_itself() {
        for have in TokenRight::ALL {
            let g = grant(&[have], None);
            assert_eq!(TokenRight::parse(have.as_str()), Some(have));
            for want in TokenRight::ALL {
                let expected = if have == want {
                    Ok(())
                } else {
                    Err(TokenDenied::MissingRight(want))
                };
                assert_eq!(g.check(Some(want), Target::App("blog")), expected);
            }
            assert_eq!(g.check(None, Target::Listed), Ok(()));
        }
        assert_eq!(TokenRight::parse("admin"), None);
    }

    #[test]
    fn a_token_for_some_apps_stays_with_them() {
        let g = grant(&[TokenRight::Read], Some(&["blog"]));
        let read = Some(TokenRight::Read);
        assert_eq!(g.check(read, Target::App("blog")), Ok(()));
        assert_eq!(
            g.check(read, Target::App("shop")),
            Err(TokenDenied::OtherApp)
        );
        assert_eq!(
            g.check(read, Target::Server),
            Err(TokenDenied::NeedsAllApps)
        );
        assert_eq!(g.check(read, Target::Listed), Ok(()));
        // Every app it was for has been deleted.
        let g = grant(&[TokenRight::Read], Some(&[]));
        assert_eq!(
            g.check(read, Target::App("blog")),
            Err(TokenDenied::OtherApp)
        );
    }

    #[test]
    fn high_risk_is_closed_to_every_token() {
        assert_eq!(token_may(RiskLevel::High), Err(TokenDenied::NotForTokens));
        for risk in [RiskLevel::Read, RiskLevel::Low, RiskLevel::Medium] {
            assert_eq!(token_may(risk), Ok(()));
        }
    }
}
