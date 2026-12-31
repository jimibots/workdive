//! Risk-advice prefetch: a streamed tool call whose JSON arguments just
//! completed can start its `risk_escalation` question before the accepted
//! batch arrives (the model is still writing later steps). The admission
//! decision for that same action on that same frame then reuses the in-flight
//! answer instead of asking the decider again.
//!
//! Safety constraints, all enforced by the key and by `take_allow`:
//! - The key carries the observation id the action was planned on: a prefetch
//!   made against an older frame can never answer a decision made on a newer
//!   one. A changed frame makes the entry unreachable, and `clear` frees it.
//! - The key carries a digest of the exact `Update`, so a prefetch for
//!   "click Save" cannot answer "click Delete".
//! - Only `Allow` is ever reused. A `Review`, an error or a timeout is never
//!   cached, so the normal decision path handles it and a prefetch can never
//!   turn a suspected action into an allowed one.
//! - The mandatory floor, policy lists and focus evidence run before the
//!   cache is consulted; the cache only replaces the optional decider call.
//! - Entries expire after [`PREFETCH_TTL`] and are bounded in number.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::models::RiskEscalation;

/// A prefetched answer is only useful while the model is still streaming the
/// rest of its turn. Older than this it is dropped and the decider is asked.
const PREFETCH_TTL: Duration = Duration::from_secs(8);
/// Upper bound on stored questions; a long turn with many steps keeps only
/// the most recent ones.
const MAX_PREFETCHES: usize = 32;

/// Identifies one risk question: the exact action, on the observation it was
/// planned on.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct VerdictKey {
    pub observation_id: u64,
    pub action: u64,
    /// The editable-focus evidence the question was asked with. The risk
    /// answer for text entry depends on it, so an answer produced with no
    /// evidence (`None`, as a stream prefetch always has) can never stand in
    /// for an admission that read `Some(true)` or `Some(false)`.
    pub editable: Option<bool>,
}

/// Digest of a normalized `Update`. Uses the wire serialization, so every
/// field a decider can read contributes to the key.
pub(crate) fn digest(update: &crate::control::Update) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    let text = serde_json::to_string(update).unwrap_or_default();
    text.hash(&mut hasher);
    hasher.finish()
}

struct Entry {
    created: Instant,
    result: Arc<Mutex<Option<RiskEscalation>>>,
}

/// Shared slot a prefetch fills from the stream task and admission consults
/// on the owner task.
#[derive(Clone, Default)]
pub(crate) struct VerdictCache {
    entries: Arc<Mutex<HashMap<VerdictKey, Entry>>>,
}

impl VerdictCache {
    /// Reserve the question as in flight. Returns the handle its spawned task
    /// completes with [`VerdictHandle::complete`]. `None` when the same
    /// question is already in flight or answered.
    pub(crate) fn reserve(&self, key: VerdictKey) -> Option<VerdictHandle> {
        let mut entries = self.entries.lock().unwrap();
        entries.retain(|_, entry| entry.created.elapsed() < PREFETCH_TTL);
        if entries.contains_key(&key) {
            return None;
        }
        if entries.len() >= MAX_PREFETCHES
            && let Some(oldest) = entries
                .iter()
                .min_by_key(|(_, entry)| entry.created)
                .map(|(key, _)| key.clone())
        {
            entries.remove(&oldest);
        }
        let result = Arc::new(Mutex::new(None));
        entries.insert(
            key,
            Entry {
                created: Instant::now(),
                result: result.clone(),
            },
        );
        Some(VerdictHandle { result })
    }

    /// Take a prefetched `Allow` for exactly this question, if one is ready.
    /// `Review`, an unfinished question or an expired entry return `false`, so
    /// the decider runs as usual. The entry is consumed either way: a `Review`
    /// answer is dropped and anything asked again goes back to the decider.
    pub(crate) fn take_allow(&self, key: &VerdictKey) -> bool {
        let mut entries = self.entries.lock().unwrap();
        let Some(entry) = entries.get(key) else {
            return false;
        };
        if entry.created.elapsed() >= PREFETCH_TTL {
            entries.remove(key);
            return false;
        }
        let outcome = entry.result.lock().unwrap().take();
        if outcome.is_some() {
            entries.remove(key);
        }
        outcome == Some(RiskEscalation::Allow)
    }

    /// Drop every prefetched question (a new observation replaced the frame).
    pub(crate) fn clear(&self) {
        self.entries.lock().unwrap().clear();
    }

    /// Number of entries currently held; for tests.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.lock().unwrap().len()
    }
}

/// One in-flight prefetch. Completing it publishes the outcome.
pub(crate) struct VerdictHandle {
    result: Arc<Mutex<Option<RiskEscalation>>>,
}

impl VerdictHandle {
    pub(crate) fn complete(self, verdict: RiskEscalation) {
        *self.result.lock().unwrap() = Some(verdict);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_allow_answer_is_reused_and_a_review_is_dropped() {
        let cache = VerdictCache::default();
        let key = VerdictKey {
            observation_id: 7,
            action: 42,
            editable: None,
        };
        // A review answer is never taken from the cache.
        let handle = cache.reserve(key.clone()).unwrap();
        handle.complete(RiskEscalation::Review);
        assert!(!cache.take_allow(&key));
        // The entry stays (a second admission for the same question would be
        // a different decision); a fresh cache section proves the allow path.
        cache.clear();

        // An allow answer is taken exactly once.
        let handle = cache.reserve(key.clone()).unwrap();
        handle.complete(RiskEscalation::Allow);
        assert!(cache.take_allow(&key));
        assert!(!cache.take_allow(&key));

        // A different observation id or action digest never matches.
        let handle = cache.reserve(key.clone()).unwrap();
        handle.complete(RiskEscalation::Allow);
        assert!(!cache.take_allow(&VerdictKey {
            observation_id: 8,
            action: 42,
            editable: None,
        }));
        assert!(!cache.take_allow(&VerdictKey {
            observation_id: 7,
            action: 43,
            editable: None,
        }));
        // Focus evidence is part of the question: an answer asked without it
        // never answers an admission that read the field as editable.
        assert!(!cache.take_allow(&VerdictKey {
            observation_id: 7,
            action: 42,
            editable: Some(true),
        }));
        // A duplicate reservation for the same question is ignored.
        assert!(cache.reserve(key.clone()).is_none());
        cache.clear();
        assert_eq!(cache.len(), 0);
    }
}
