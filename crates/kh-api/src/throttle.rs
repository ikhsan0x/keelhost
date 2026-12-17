//! Progressive lockout: after 5 failures, 1 minute, doubling to 1 hour.

use kh_store::auth::Throttle;

use crate::{ApiError, ApiResult, AppState};

pub(crate) const FREE_FAILURES: i64 = 5;
pub(crate) const FIRST_LOCK_SECS: i64 = 60;
pub(crate) const MAX_LOCK_SECS: i64 = 60 * 60;
pub(crate) const SETUP_KEY: &str = "setup";

pub(crate) fn user_key(username: &str) -> String {
    format!("user:{}", username.to_ascii_lowercase())
}

pub(crate) fn lock_secs(failures: i64) -> i64 {
    if failures < FREE_FAILURES {
        return 0;
    }
    let doublings = u32::try_from((failures - FREE_FAILURES).min(6)).unwrap_or(6);
    (FIRST_LOCK_SECS << doublings).min(MAX_LOCK_SECS)
}

pub(crate) fn check(state: &AppState, key: &str, now: i64) -> ApiResult<()> {
    let t = state.store.throttle(key)?;
    if t.locked_until > now {
        return Err(ApiError::Locked(t.locked_until - now));
    }
    Ok(())
}

pub(crate) fn fail(state: &AppState, key: &str, now: i64) -> ApiResult<()> {
    let t = state.store.throttle(key)?;
    let failures = t.failures + 1;
    let lock = lock_secs(failures);
    let locked_until = if lock > 0 { now + lock } else { 0 };
    state.store.set_throttle(
        key,
        Throttle {
            failures,
            locked_until,
        },
        now,
    )?;
    Ok(())
}

pub(crate) fn clear(state: &AppState, key: &str) -> ApiResult<()> {
    state.store.clear_throttle(key)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_grows_and_caps() {
        assert_eq!(lock_secs(4), 0);
        assert_eq!(lock_secs(5), 60);
        assert_eq!(lock_secs(6), 120);
        assert_eq!(lock_secs(10), 1920);
        assert_eq!(lock_secs(11), 3600);
        assert_eq!(lock_secs(500), 3600);
    }
}
