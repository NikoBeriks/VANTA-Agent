use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::Semaphore;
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
    pub total_requests: u64,
    pub subagent_tokens_used: HashMap<String, u64>,
    pub subagent_limits: HashMap<String, u64>,
    pub rate_limited_count: u64,
}

struct BudgetState {
    total_tokens_used: u64,
    total_requests: u64,
    rate_limited_count: u64,
    subagent_tokens_used: HashMap<String, u64>,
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

impl ApiBudgetManager {
    pub fn new(config: ApiBudgetConfig) -> Self {
        let conc = config.max_concurrency.clamp(1, 8);
        Self {
            config,
            semaphore: Arc::new(Semaphore::new(conc)),
            state: Arc::new(Mutex::new(BudgetState {
                total_tokens_used: 0,
                total_requests: 0,
                rate_limited_count: 0,
                subagent_tokens_used: HashMap::new(),
                subagent_limits: HashMap::new(),
                request_timestamps: VecDeque::new(),
            })),
        }
    }

    pub fn allocate_subagent_budget(&self, subagent_id: &str, limit: u64) -> Result<(), String> {
        let mut st = self.state.lock().map_err(|_| "Budget lock poisoned")?;
        let remaining_global = self.config.total_token_budget.saturating_sub(st.total_tokens_used);
        if remaining_global == 0 {
            return Err("Общий токенный бюджет задачи исчерпан".into());
        }
        let capped = limit.min(remaining_global);
        st.subagent_limits.insert(subagent_id.to_string(), capped);
        Ok(())
    }

    pub fn can_request(&self, subagent_id: &str) -> Result<(), String> {
        let st = self.state.lock().map_err(|_| "Budget lock poisoned")?;
        if st.total_tokens_used >= self.config.total_token_budget {
            return Err("Исчерпан общий токенный бюджет задачи".into());
        }
        if let Some(&limit) = st.subagent_limits.get(subagent_id) {
            let used = st.subagent_tokens_used.get(subagent_id).copied().unwrap_or(0);
            if used >= limit {
                return Err(format!(
                    "Исчерпан бюджет субагента '{subagent_id}' ({used}/{limit} токенов)"
                ));
            }
        }
        Ok(())
    }

    pub fn record_usage(&self, subagent_id: &str, tokens: u64) {
        if let Ok(mut st) = self.state.lock() {
            st.total_tokens_used = st.total_tokens_used.saturating_add(tokens);
            st.total_requests = st.total_requests.saturating_add(1);
            let entry = st.subagent_tokens_used.entry(subagent_id.to_string()).or_insert(0);
            *entry = entry.saturating_add(tokens);
        }
    }

    pub fn record_rate_limit(&self) {
        if let Ok(mut st) = self.state.lock() {
            st.rate_limited_count = st.rate_limited_count.saturating_add(1);
        }
    }

    pub fn snapshot(&self) -> BudgetSnapshot {
        let st = self.state.lock().expect("Budget lock poisoned");
        BudgetSnapshot {
            total_token_budget: self.config.total_token_budget,
            total_tokens_used: st.total_tokens_used,
            total_requests: st.total_requests,
            subagent_tokens_used: st.subagent_tokens_used.clone(),
            subagent_limits: st.subagent_limits.clone(),
            rate_limited_count: st.rate_limited_count,
        }
    }

    /// Acquires concurrency slot and enforces RPM window before sending an API request.
    pub async fn acquire_slot(
        &self,
        subagent_id: &str,
        cancel: &CancellationToken,
    ) -> Result<tokio::sync::OwnedSemaphorePermit, String> {
        self.can_request(subagent_id)?;

        let permit = tokio::select! {
            _ = cancel.cancelled() => return Err("Запрос отменён".into()),
            res = self.semaphore.clone().acquire_owned() => res.map_err(|_| "Семафор закрыт".to_string())?,
        };

        // Enforce RPM sliding window
        loop {
            if cancel.is_cancelled() {
                return Err("Запрос отменён".into());
            }
            let wait_for = {
                let mut st = self.state.lock().map_err(|_| "Budget lock poisoned")?;
                let now = Instant::now();
                let window = Duration::from_secs(60);
                while let Some(&front) = st.request_timestamps.front() {
                    if now.duration_since(front) >= window {
                        st.request_timestamps.pop_front();
                    } else {
                        break;
                    }
                }
                if st.request_timestamps.len() < self.config.rpm_limit as usize {
                    st.request_timestamps.push_back(now);
                    None
                } else {
                    let oldest = *st.request_timestamps.front().unwrap();
                    Some(window.saturating_sub(now.duration_since(oldest)))
                }
            };

            match wait_for {
                None => break,
                Some(dur) => {
                    tokio::select! {
                        _ = cancel.cancelled() => return Err("Запрос отменён".into()),
                        _ = tokio::time::sleep(dur.min(Duration::from_millis(250))) => {}
                    }
                }
            }
        }

        Ok(permit)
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

    #[test]
    fn backoff_increases_with_jitter() {
        let mgr = ApiBudgetManager::new(ApiBudgetConfig::default());
        let d0 = mgr.backoff_with_jitter(0, None, 42);
        let d2 = mgr.backoff_with_jitter(2, None, 42);
        assert!(d2 > d0);
    }
}
