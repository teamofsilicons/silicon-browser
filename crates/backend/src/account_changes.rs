//! Accounts which changed a moment ago, as the webhook said. [`crate::auth`] asks Accounts about them again.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use tokio::time::Instant;

/// `TokenChecker` hears of a sign-out from Accounts itself, and without that connection it forgets an answer after
/// three minutes. So a change matters here for exactly as long.
pub const REMEMBER_SIGN_INS: Duration = Duration::from_secs(180);

#[derive(Default)]
pub struct AccountChanges {
    /// By account UUID. The empty one stands for everybody.
    changed: Mutex<HashMap<String, Instant>>,
}

impl AccountChanges {
    /// Something about this account changed. Nothing in `account` means that nobody knows about whom it was.
    pub fn note(&self, account: &str) {
        let mut changed = self.changed.lock().unwrap_or_else(PoisonError::into_inner);
        changed.retain(|_, at| at.elapsed() < REMEMBER_SIGN_INS);
        changed.insert(account.to_owned(), Instant::now());
    }

    pub fn lately(&self, account: &str) -> bool {
        let changed = self.changed.lock().unwrap_or_else(PoisonError::into_inner);
        ["", account].iter().any(|name| changed.get(*name).is_some_and(|at| at.elapsed() < REMEMBER_SIGN_INS))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_change_counts_for_three_minutes_and_only_for_its_account() {
        let changes = AccountChanges::default();
        changes.note("ada");
        assert!(changes.lately("ada") && !changes.lately("bob"));
        tokio::time::advance(REMEMBER_SIGN_INS - Duration::from_secs(1)).await;
        assert!(changes.lately("ada"));
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(!changes.lately("ada"));
        changes.note("");
        assert!(changes.lately("bob"));
        assert_eq!(changes.changed.lock().unwrap().len(), 1, "what is over is forgotten");
    }
}
