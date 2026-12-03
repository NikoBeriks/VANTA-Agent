use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ApiBudgetConfig {
    pub total_token_budget: u64,
    pub max_concurrency: usize,
    pub rpm_limit: u32,
    pub base_backoff_ms: u64,
    pub max_backoff_ms: u64,
}

impl Default for ApiBudgetConfig {
    fn default() -> Self {
        Self {
            total_token_budget: 200_000,
            max_concurrency: 1, // Economical sequential default
            rpm_limit: 20,
            base_backoff_ms: 500,
            max_backoff_ms: 30_000,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct BudgetSnapshot {
    pub total_token_budget: u64,
    pub total_tokens_used: u64,
    pub total_reserved_tokens: u64,
    pub total_requests: u64,
    pub subagent_tokens_used: HashMap<String, u64>,
    pub subagent_limits: HashMap<String, u64>,
    pub rate_limited_count: u64,
}

struct BudgetState {
    total_tokens_used: u64,
    total_reserved_tokens: u64,
    total_requests: u64,
    rate_limited_count: u64,
    subagent_tokens_used: HashMap<String, u64>,
    subagent_reserved_tokens: HashMap<String, u64>,
    subagent_limits: HashMap<String, u64>,
    request_timestamps: VecDeque<Instant>,
}

/// Shared API queue, RPM limiter, exponential backoff with jitter, and hierarchical token budgets.
/// Integrates with Giga Harness Multi-Key Manager without rotating keys to bypass provider limits.
#[derive(Clone)]
pub struct ApiBudgetManager {
    config: ApiBudgetConfig,
    semaphore: Arc<Semaphore>,
    state: Arc<Mutex<BudgetState>>,
}

/// RAII lease for a single API request. Reserves estimated tokens upfront and releases
/// the reservation if dropped before sending. A sent lease without a reply
/// charges the prompt estimate when dropped.
pub struct BudgetLease {
    manager: ApiBudgetManager,
    subagent_id: String,
    reserved_tokens: u64,
    _permit: OwnedSemaphorePermit,
    committed: bool,
    charge_if_dropped: bool,
}

impl BudgetLease {
    pub(crate) fn mark_sent(&mut self) {
        self.charge_if_dropped = true;
    }

    pub fn commit(mut self, actual_tokens: u64) {
        self.committed = true;
        self.manager
            .commit_reservation(&self.subagent_id, self.reserved_tokens, actual_tokens);
    }
}

impl Drop for BudgetLease {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        if self.charge_if_dropped {
            self.manager.commit_reservation(
                &self.subagent_id,
                self.reserved_tokens,
                self.reserved_tokens,
            );
        } else {
            self.manager
                .release_reservation(&self.subagent_id, self.reserved_tokens);
        }
    }
}

impl ApiBudgetManager {
    pub fn new(config: ApiBudgetConfig) -> Self {
        let conc = config.max_concurrency.clamp(1, 8);
        Self {
            config,
            semaphore: Arc::new(Semaphore::new(conc)),
            state: Arc::new(Mutex::new(BudgetState {
                total_tokens_used: 0,
                total_reserved_tokens: 0,
                total_requests: 0,
                rate_limited_count: 0,
                subagent_tokens_used: HashMap::new(),
                subagent_reserved_tokens: HashMap::new(),
                subagent_limits: HashMap::new(),
                request_timestamps: VecDeque::new(),
            })),
        }
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, BudgetState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn allocate_subagent_budget(&self, subagent_id: &str, limit: u64) -> Result<(), String> {
        let mut st = self.lock_state();
        let remaining_global = self
            .config
            .total_token_budget
            .saturating_sub(st.total_tokens_used.saturating_add(st.total_reserved_tokens));
        if remaining_global == 0 {
            return Err("Общий токенный бюджет задачи исчерпан".into());
        }
        let capped = limit.min(remaining_global);
        st.subagent_limits.insert(subagent_id.to_string(), capped);
        Ok(())
    }

    pub fn remaining_global(&self) -> u64 {
        let st = self.lock_state();
        self.config
            .total_token_budget
            .saturating_sub(st.total_tokens_used.saturating_add(st.total_reserved_tokens))
    }

    pub fn remaining_subagent(&self, subagent_id: &str) -> u64 {
        let st = self.lock_state();
        let global_rem = self
            .config
            .total_token_budget
            .saturating_sub(st.total_tokens_used.saturating_add(st.total_reserved_tokens));
        if let Some(&limit) = st.subagent_limits.get(subagent_id) {
            let used = st.subagent_tokens_used.get(subagent_id).copied().unwrap_or(0);
            let reserved = st
                .subagent_reserved_tokens
                .get(subagent_id)
                .copied()
                .unwrap_or(0);
            limit
                .saturating_sub(used.saturating_add(reserved))
                .min(global_rem)
        } else {
            global_rem
        }
    }

    pub fn can_request(&self, subagent_id: &str) -> Result<(), String> {
        self.can_reserve(subagent_id, 0)
    }

    pub(crate) fn can_reserve(&self, subagent_id: &str, estimated_tokens: u64) -> Result<(), String> {
        let st = self.lock_state();
        let global_committed = st.total_tokens_used.saturating_add(st.total_reserved_tokens);
        if global_committed >= self.config.total_token_budget
            || global_committed.saturating_add(estimated_tokens) > self.config.total_token_budget
        {
            return Err("Исчерпан общий токенный бюджет задачи".into());
        }
        if let Some(&limit) = st.subagent_limits.get(subagent_id) {
            let used = st.subagent_tokens_used.get(subagent_id).copied().unwrap_or(0);
            let reserved = st
                .subagent_reserved_tokens
                .get(subagent_id)
                .copied()
                .unwrap_or(0);
            let committed = used.saturating_add(reserved);
            if committed >= limit || committed.saturating_add(estimated_tokens) > limit {
                return Err(format!(
                    "Исчерпан бюджет субагента '{subagent_id}' ({committed}/{limit} токенов)"
                ));
            }
        }
        Ok(())
    }

    fn try_reserve(&self, subagent_id: &str, estimated_tokens: u64) -> Result<(), String> {
        let mut st = self.lock_state();
        let global_committed = st.total_tokens_used.saturating_add(st.total_reserved_tokens);
        if global_committed >= self.config.total_token_budget
            || global_committed.saturating_add(estimated_tokens) > self.config.total_token_budget
        {
            return Err("Исчерпан общий токенный бюджет задачи".into());
        }
        if let Some(&limit) = st.subagent_limits.get(subagent_id) {
            let used = st.subagent_tokens_used.get(subagent_id).copied().unwrap_or(0);
            let reserved = st
                .subagent_reserved_tokens
                .get(subagent_id)
                .copied()
                .unwrap_or(0);
            let committed = used.saturating_add(reserved);
            if committed >= limit || committed.saturating_add(estimated_tokens) > limit {
                return Err(format!(
                    "Исчерпан бюджет субагента '{subagent_id}' ({committed}/{limit} токенов)"
                ));
            }
        }
        st.total_reserved_tokens = st.total_reserved_tokens.saturating_add(estimated_tokens);
        let entry = st
            .subagent_reserved_tokens
            .entry(subagent_id.to_string())
            .or_insert(0);
        *entry = entry.saturating_add(estimated_tokens);
        Ok(())
    }

    fn release_reservation(&self, subagent_id: &str, reserved_tokens: u64) {
        let mut st = self.lock_state();
        st.total_reserved_tokens = st.total_reserved_tokens.saturating_sub(reserved_tokens);
        if let Some(entry) = st.subagent_reserved_tokens.get_mut(subagent_id) {
            *entry = entry.saturating_sub(reserved_tokens);
        }
    }

    fn commit_reservation(&self, subagent_id: &str, reserved_tokens: u64, actual_tokens: u64) {
        let mut st = self.lock_state();
        st.total_reserved_tokens = st.total_reserved_tokens.saturating_sub(reserved_tokens);
        if let Some(entry) = st.subagent_reserved_tokens.get_mut(subagent_id) {
            *entry = entry.saturating_sub(reserved_tokens);
        }
        st.total_tokens_used = st.total_tokens_used.saturating_add(actual_tokens);
        st.total_requests = st.total_requests.saturating_add(1);
        let used = st
            .subagent_tokens_used
            .entry(subagent_id.to_string())
            .or_insert(0);
        *used = used.saturating_add(actual_tokens);
    }

    pub fn record_usage(&self, subagent_id: &str, tokens: u64) {
        self.commit_reservation(subagent_id, 0, tokens);
    }

    pub fn record_rate_limit(&self) {
        let mut st = self.lock_state();
        st.rate_limited_count = st.rate_limited_count.saturating_add(1);
    }

    pub fn snapshot(&self) -> BudgetSnapshot {
        let st = self.lock_state();
        BudgetSnapshot {
            total_token_budget: self.config.total_token_budget,
            total_tokens_used: st.total_tokens_used,
            total_reserved_tokens: st.total_reserved_tokens,
            total_requests: st.total_requests,
            subagent_tokens_used: st.subagent_tokens_used.clone(),
            subagent_limits: st.subagent_limits.clone(),
            rate_limited_count: st.rate_limited_count,
        }
    }

    async fn wait_rpm_window(&self, cancel: &CancellationToken) -> Result<(), String> {
        let limit = self.config.rpm_limit.max(1) as usize;
        loop {
            if cancel.is_cancelled() {
                return Err("Запрос отменён".into());
            }
            let wait_for = {
                let mut st = self.lock_state();
                let now = Instant::now();
                let window = Duration::from_secs(60);
                while let Some(&front) = st.request_timestamps.front() {
                    if now.duration_since(front) >= window {
                        st.request_timestamps.pop_front();
                    } else {
                        break;
                    }
                }
                if st.request_timestamps.len() < limit {
                    st.request_timestamps.push_back(now);
                    None
                } else {
                    let oldest = *st.request_timestamps.front().unwrap();
                    Some(window.saturating_sub(now.duration_since(oldest)))
                }
            };

            match wait_for {
                None => return Ok(()),
                Some(dur) => {
                    tokio::select! {
                        _ = cancel.cancelled() => return Err("Запрос отменён".into()),
                        _ = tokio::time::sleep(dur.min(Duration::from_millis(250))) => {}
                    }
                }
            }
        }
    }

    /// Acquires concurrency slot and enforces RPM window before sending an API request.
    pub async fn acquire_slot(
        &self,
        subagent_id: &str,
        cancel: &CancellationToken,
    ) -> Result<OwnedSemaphorePermit, String> {
        self.can_request(subagent_id)?;
        let permit = tokio::select! {
            _ = cancel.cancelled() => return Err("Запрос отменён".into()),
            res = self.semaphore.clone().acquire_owned() => res.map_err(|_| "Семафор закрыт".to_string())?,
        };
        self.can_request(subagent_id)?;
        self.wait_rpm_window(cancel).await?;
        Ok(permit)
    }

    /// Acquires a concurrency slot, enforces the RPM sliding window, and atomically
    /// reserves `estimated_tokens` against both subagent and global budgets.
    pub async fn acquire_request_slot(
        &self,
        subagent_id: &str,
        estimated_tokens: u64,
        cancel: &CancellationToken,
    ) -> Result<BudgetLease, String> {
        self.can_reserve(subagent_id, estimated_tokens)?;
        let permit = tokio::select! {
            _ = cancel.cancelled() => return Err("Запрос отменён".into()),
            res = self.semaphore.clone().acquire_owned() => res.map_err(|_| "Семафор закрыт".to_string())?,
        };
        self.try_reserve(subagent_id, estimated_tokens)?;
        let lease = BudgetLease {
            manager: self.clone(),
            subagent_id: subagent_id.to_string(),
            reserved_tokens: estimated_tokens,
            _permit: permit,
            committed: false,
            charge_if_dropped: false,
        };
        self.wait_rpm_window(cancel).await?;
        Ok(lease)
    }

    /// Computes HTTP 429 exponential backoff with jitter.
    pub fn backoff_with_jitter(&self, attempt: u32, retry_after_ms: Option<u64>, seed: u64) -> Duration {
        let exp = self
            .config
            .base_backoff_ms
            .saturating_mul(1u64 << attempt.min(6));
        let capped = exp.min(self.config.max_backoff_ms);
        let jitter = (seed.wrapping_mul(6364136223846793005).wrapping_add(1) % 250) + 50;
        let total = retry_after_ms.unwrap_or(capped).max(capped).saturating_add(jitter);
        Duration::from_millis(total.min(self.config.max_backoff_ms))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn subagent_budget_exhaustion_does_not_leak_or_affect_others() {
        let mgr = ApiBudgetManager::new(ApiBudgetConfig {
            total_token_budget: 10_000,
            max_concurrency: 2,
            rpm_limit: 60,
            ..ApiBudgetConfig::default()
        });
        mgr.allocate_subagent_budget("sub-a", 1_000).unwrap();
        mgr.allocate_subagent_budget("sub-b", 5_000).unwrap();

        mgr.record_usage("sub-a", 1_000);
        let err = mgr.can_request("sub-a").unwrap_err();
        assert!(err.contains("Исчерпан бюджет субагента"));

        // sub-b still has budget available
        mgr.can_request("sub-b").unwrap();
        let _permit = mgr.acquire_slot("sub-b", &CancellationToken::new()).await.unwrap();

        let snap = mgr.snapshot();
        assert_eq!(snap.total_tokens_used, 1_000);
    }

    #[tokio::test]
    async fn concurrent_leases_reserve_against_global_budget_atomically() {
        let mgr = ApiBudgetManager::new(ApiBudgetConfig {
            total_token_budget: 1_000,
            max_concurrency: 2,
            rpm_limit: 60,
            ..ApiBudgetConfig::default()
        });
        mgr.allocate_subagent_budget("sub-1", 800).unwrap();
        mgr.allocate_subagent_budget("sub-2", 800).unwrap();

        let lease1 = mgr
            .acquire_request_slot("sub-1", 700, &CancellationToken::new())
            .await
            .unwrap();
        // Second concurrent request for 500 would exceed global 1000 (700 reserved + 500 = 1200)
        assert!(mgr
            .acquire_request_slot("sub-2", 500, &CancellationToken::new())
            .await
            .is_err());

        // Dropping lease1 without commit releases the reservation cleanly
        drop(lease1);
        let lease2 = mgr
            .acquire_request_slot("sub-2", 500, &CancellationToken::new())
            .await
            .unwrap();
        lease2.commit(450);
        assert_eq!(mgr.snapshot().total_tokens_used, 450);
        assert_eq!(mgr.snapshot().total_reserved_tokens, 0);
    }

    #[test]
    fn backoff_increases_with_jitter() {
        let mgr = ApiBudgetManager::new(ApiBudgetConfig::default());
        let d0 = mgr.backoff_with_jitter(0, None, 42);
        let d2 = mgr.backoff_with_jitter(2, None, 42);
        assert!(d2 > d0);
    }
}
