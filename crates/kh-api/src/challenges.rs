//! Challenges waiting for a passkey's answer. They live in memory: each is
//! used once, for one purpose, within five minutes, and a restart only
//! means pressing the button again.

use std::collections::VecDeque;
use std::sync::{Mutex, PoisonError};

use kh_secrets::passkey::{Challenge, RelyingParty, new_challenge};

use crate::ApiResult;

pub(crate) const CHALLENGE_SECS: i64 = 5 * 60;
/// The oldest makes room. Anyone who reaches the panel can ask for a
/// sign-in challenge, so those are kept apart: a flood of them cannot push
/// out the challenges of a signed-in owner, nor grow the panel's memory.
const MAX_SIGN_IN: usize = 512;
const MAX_SIGNED_IN: usize = 64;

/// What an answer may be used for. Holds the session's token hash where
/// there is a session, so an answer cannot move to another one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Purpose {
    SignIn,
    StepUp(String),
    Register(String),
}

struct Pending {
    challenge: Challenge,
    purpose: Purpose,
    site: RelyingParty,
    expires_at: i64,
}

#[derive(Default)]
pub(crate) struct Challenges {
    sign_in: Mutex<VecDeque<Pending>>,
    signed_in: Mutex<VecDeque<Pending>>,
}

impl Challenges {
    fn pool(&self, purpose: &Purpose) -> (&Mutex<VecDeque<Pending>>, usize) {
        match purpose {
            Purpose::SignIn => (&self.sign_in, MAX_SIGN_IN),
            Purpose::StepUp(_) | Purpose::Register(_) => (&self.signed_in, MAX_SIGNED_IN),
        }
    }

    pub(crate) fn issue(
        &self,
        purpose: Purpose,
        site: RelyingParty,
        now: i64,
    ) -> ApiResult<Challenge> {
        let challenge = new_challenge()?;
        let (pool, max) = self.pool(&purpose);
        let mut pool = pool.lock().unwrap_or_else(PoisonError::into_inner);
        pool.retain(|p| p.expires_at > now);
        while pool.len() >= max {
            pool.pop_front();
        }
        pool.push_back(Pending {
            challenge,
            purpose,
            site,
            expires_at: now + CHALLENGE_SECS,
        });
        Ok(challenge)
    }

    /// Spends a challenge. Returns the address it was issued for if it was
    /// for this purpose and has not expired.
    pub(crate) fn take(
        &self,
        challenge: &Challenge,
        purpose: &Purpose,
        now: i64,
    ) -> Option<RelyingParty> {
        let (pool, _) = self.pool(purpose);
        let mut pool = pool.lock().unwrap_or_else(PoisonError::into_inner);
        let at = pool.iter().position(|p| p.challenge == *challenge)?;
        let pending = pool.remove(at)?;
        (pending.purpose == *purpose && pending.expires_at > now).then_some(pending.site)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn site() -> RelyingParty {
        RelyingParty::from_origin("http://localhost:8470").unwrap()
    }

    #[test]
    fn a_challenge_works_once_for_its_purpose_in_time() {
        let c = Challenges::default();
        let one = c.issue(Purpose::SignIn, site(), 0).unwrap();
        assert_eq!(c.take(&one, &Purpose::SignIn, 1), Some(site()));
        assert_eq!(c.take(&one, &Purpose::SignIn, 1), None, "used");

        let late = c.issue(Purpose::SignIn, site(), 0).unwrap();
        assert_eq!(c.take(&late, &Purpose::SignIn, CHALLENGE_SECS), None);

        let step_up = Purpose::StepUp("a".into());
        let mine = c.issue(step_up.clone(), site(), 0).unwrap();
        assert_eq!(c.take(&mine, &Purpose::SignIn, 1), None);
        assert_eq!(c.take(&mine, &Purpose::StepUp("b".into()), 1), None);
        assert_eq!(c.take(&mine, &step_up, 1), None, "a wrong use spends it");
    }

    #[test]
    fn a_flood_of_sign_ins_is_bounded_and_kept_apart() {
        let c = Challenges::default();
        let register = Purpose::Register("a".into());
        let mine = c.issue(register.clone(), site(), 0).unwrap();
        let first = c.issue(Purpose::SignIn, site(), 0).unwrap();
        for _ in 0..MAX_SIGN_IN {
            c.issue(Purpose::SignIn, site(), 0).unwrap();
        }
        assert_eq!(c.sign_in.lock().unwrap().len(), MAX_SIGN_IN);
        assert_eq!(c.take(&first, &Purpose::SignIn, 1), None);
        assert_eq!(c.take(&mine, &register, 1), Some(site()));
    }
}
