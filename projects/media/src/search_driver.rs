use crate::{MediaError, MediaIdentity};
use serde::{Deserialize, Serialize};
use utils::time::Deadline;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Copy)]
pub struct SearchPolicy {
    pub min_interval_secs: u64,
    pub cooldown_secs: u64,
    pub prefer_global: bool,
    #[serde(default = "default_request_pace_ms")]
    pub request_pace_ms: u64,
}

const fn default_request_pace_ms() -> u64 {
    2000
}

impl Default for SearchPolicy {
    fn default() -> Self {
        Self {
            min_interval_secs: 300,
            cooldown_secs: 45,
            prefer_global: true,
            request_pace_ms: default_request_pace_ms(),
        }
    }
}

pub const MIN_REQUEST_PACE: std::time::Duration = std::time::Duration::from_millis(500);

fn request_pace(policy: &SearchPolicy) -> std::time::Duration {
    std::time::Duration::from_millis(policy.request_pace_ms).max(MIN_REQUEST_PACE)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Budget {
    limit: usize,
    pace: std::time::Duration,
    deadline: Option<Deadline>,
    used: usize,
    _not_copy: utils::marker::NotCopy,
}

impl Budget {
    pub fn new(limit: usize, policy: &SearchPolicy) -> Result<Self, MediaError> {
        if limit == 0 {
            return Err(MediaError::Other("limit must be at least 1".into()));
        }
        Ok(Self {
            limit,
            pace: request_pace(policy),
            deadline: None,
            used: 0,
            _not_copy: utils::marker::NotCopy::default(),
        })
    }

    #[must_use]
    pub fn unlimited(policy: &SearchPolicy) -> Self {
        Self {
            limit: usize::MAX,
            pace: request_pace(policy),
            deadline: None,
            used: 0,
            _not_copy: utils::marker::NotCopy::default(),
        }
    }

    #[must_use]
    pub fn with_deadline(mut self, within: std::time::Duration) -> Self {
        self.deadline = Some(Deadline::after(within));
        self
    }

    #[must_use]
    pub fn expired(&self) -> bool {
        self.deadline.is_some_and(|d| d.reached())
    }

    pub(crate) const fn deadline(&self) -> Option<&Deadline> {
        self.deadline.as_ref()
    }

    #[must_use]
    pub const fn used(&self) -> usize {
        self.used
    }

    #[must_use]
    pub const fn left(&self) -> usize {
        self.limit.saturating_sub(self.used)
    }

    #[must_use]
    pub fn take(&self, wanted: usize) -> usize {
        wanted.min(self.left())
    }

    pub(crate) const fn spend(&mut self, n: usize) {
        self.used += n;
    }

    pub(crate) async fn pace(&self) {
        if self.used == 0 {
            return;
        }
        let wait = self
            .deadline
            .map_or(self.pace, |d| self.pace.min(d.remaining()));
        tokio::time::sleep(wait).await;
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RateState {
    #[serde(default)]
    pub last_search_at: Option<u64>,
    #[serde(default)]
    pub cooldown_until: Option<u64>,
}

impl RateState {
    #[must_use]
    pub const fn after_429(&self, now: u64, policy: &SearchPolicy) -> Self {
        Self {
            last_search_at: self.last_search_at,
            cooldown_until: Some(now + policy.cooldown_secs),
        }
    }

    #[must_use]
    pub const fn after_search(&self, now: u64) -> Self {
        Self {
            last_search_at: Some(now),
            cooldown_until: self.cooldown_until,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitReason {
    Throttled,
    MinInterval,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "action")]
pub enum SearchDecision {
    Idle,
    Search {
        global: bool,
        items: Vec<MediaIdentity>,
    },
    Wait {
        wait_secs: u64,
        reason: WaitReason,
    },
}

#[must_use]
pub fn plan_search(
    now: u64,
    wanted: &[MediaIdentity],
    state: &RateState,
    policy: &SearchPolicy,
) -> SearchDecision {
    if wanted.is_empty() {
        return SearchDecision::Idle;
    }
    if let Some(until) = state.cooldown_until
        && now < until
    {
        return SearchDecision::Wait {
            wait_secs: until - now,
            reason: WaitReason::Throttled,
        };
    }
    if let Some(last) = state.last_search_at {
        let elapsed = now.saturating_sub(last);
        if elapsed < policy.min_interval_secs {
            return SearchDecision::Wait {
                wait_secs: policy.min_interval_secs - elapsed,
                reason: WaitReason::MinInterval,
            };
        }
    }
    SearchDecision::Search {
        global: policy.prefer_global,
        items: wanted.to_vec(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(t: &str) -> MediaIdentity {
        MediaIdentity {
            title: t.into(),
            year: None,
            external_ids: vec![],
            series: None,
        }
    }

    #[test]
    fn empty_wanted_is_idle() {
        assert_eq!(
            plan_search(1000, &[], &RateState::default(), &SearchPolicy::default()),
            SearchDecision::Idle
        );
    }

    #[test]
    fn first_run_searches_globally() {
        let d = plan_search(
            1000,
            &[id("A"), id("B")],
            &RateState::default(),
            &SearchPolicy::default(),
        );
        let SearchDecision::Search { global, items } = &d else {
            panic!("expected Search, got {d:?}")
        };
        assert!(*global);
        assert_eq!(items.len(), 2);
    }

    #[test]
    fn cooldown_after_429_blocks_and_reports_remaining() {
        let policy = SearchPolicy::default();
        let state = RateState::default().after_429(1000, &policy);
        assert_eq!(
            plan_search(1010, &[id("A")], &state, &policy),
            SearchDecision::Wait {
                wait_secs: 35,
                reason: WaitReason::Throttled
            }
        );
    }

    #[test]
    fn min_interval_gate_between_bursts() {
        let policy = SearchPolicy::default();
        let state = RateState::default().after_search(1000);
        assert_eq!(
            plan_search(1100, &[id("A")], &state, &policy),
            SearchDecision::Wait {
                wait_secs: 200,
                reason: WaitReason::MinInterval
            }
        );
        assert!(matches!(
            plan_search(1300, &[id("A")], &state, &policy),
            SearchDecision::Search { .. }
        ));
    }

    #[test]
    fn cooldown_takes_precedence_over_min_interval() {
        let policy = SearchPolicy::default();
        let state = RateState {
            last_search_at: Some(1000),
            cooldown_until: Some(1030),
        };
        assert_eq!(
            plan_search(1010, &[id("A")], &state, &policy),
            SearchDecision::Wait {
                wait_secs: 20,
                reason: WaitReason::Throttled
            }
        );
    }

    #[test]
    fn request_pace_defaults_when_absent_from_stored_policy() {
        let p: SearchPolicy = serde_json::from_str(
            r#"{"min_interval_secs":300,"cooldown_secs":45,"prefer_global":true}"#,
        )
        .unwrap();
        assert_eq!(p, SearchPolicy::default());
    }
}
