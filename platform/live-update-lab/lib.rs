//! Lab only: atomically change the version seen by new work. No install privileges,
//! model deserialization, network listener or automatic approval.
use std::sync::{Arc, RwLock};

#[derive(Debug)]
pub struct Release<T> {
    pub generation: u64,
    pub compatibility: String,
    pub loaded: T,
}
#[derive(Debug, PartialEq)]
pub enum Reject { Incompatible, Unhealthy, Stale, NoPrevious }
struct State<T> {
    current: Arc<Release<T>>,
    previous: Option<Arc<Release<T>>>,
    highest: u64,
}
pub struct Slot<T>(RwLock<State<T>>);
impl<T> Slot<T> {
    pub fn new(known_good: Release<T>) -> Self {
        let highest = known_good.generation;
        Self(RwLock::new(State { current: Arc::new(known_good), previous: None, highest }))
    }
    pub fn acquire(&self) -> Arc<Release<T>> {
        self.0.read().unwrap().current.clone()
    }
    pub fn promote(&self, candidate: Release<T>, check: impl FnOnce(&T) -> bool) -> Result<(), Reject> {
        let baseline = self.acquire();
        if candidate.compatibility != baseline.compatibility { return Err(Reject::Incompatible); }
        if candidate.generation <= baseline.generation { return Err(Reject::Stale); }
        if !check(&candidate.loaded) { return Err(Reject::Unhealthy); }
        let mut state = self.0.write().unwrap();
        if candidate.generation <= state.highest || !Arc::ptr_eq(&baseline, &state.current) {
            return Err(Reject::Stale);
        }
        state.highest = candidate.generation;
        state.previous = Some(baseline);
        state.current = Arc::new(candidate);
        Ok(())
    }
    pub fn rollback(&self) -> Result<(), Reject> {
        let mut state = self.0.write().unwrap();
        let previous = state.previous.take().ok_or(Reject::NoPrevious)?;
        state.current = previous;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn release(generation: u64, compatibility: &str, loaded: &'static str) -> Release<&'static str> {
        Release { generation, compatibility: compatibility.into(), loaded }
    }
    #[test]
    fn app_update_keeps_inflight_requests_on_original() {
        let slot = Slot::new(release(1, "app-abi-v1", "old UI"));
        let reader = slot.acquire();
        assert_eq!(slot.promote(release(2, "app-abi-v1", "new UI"), |_| true), Ok(()));
        assert_eq!(reader.loaded, "old UI");
        assert_eq!(slot.acquire().loaded, "new UI");
    }
    #[test]
    fn model_adapter_fixture_must_match_frozen_base() {
        let slot = Slot::new(release(1, "base-hash-a", "old adapter"));
        assert_eq!(slot.promote(release(2, "base-hash-b", "bad adapter"), |_| panic!("must not load")), Err(Reject::Incompatible));
        assert_eq!(slot.promote(release(2, "base-hash-a", "new adapter"), |_| true), Ok(()));
        assert_eq!(slot.acquire().loaded, "new adapter");
    }
    #[test]
    fn failed_health_check_does_not_change_live_version() {
        let slot = Slot::new(release(1, "app-v1", "good"));
        assert_eq!(slot.promote(release(2, "app-v1", "bad"), |_| false), Err(Reject::Unhealthy));
        assert_eq!(slot.acquire().loaded, "good");
    }
    #[test]
    fn rollback_keeps_failed_generation_from_being_replayed() {
        let slot = Slot::new(release(1, "app-v1", "stable"));
        slot.promote(release(2, "app-v1", "candidate"), |_| true).unwrap();
        assert_eq!(slot.rollback(), Ok(()));
        assert_eq!(slot.acquire().loaded, "stable");
        assert_eq!(slot.promote(release(2, "app-v1", "stale"), |_| true), Err(Reject::Stale));
        assert_eq!(slot.rollback(), Err(Reject::NoPrevious));
    }
    #[test]
    fn a_candidate_checked_against_an_older_live_revision_is_rejected() {
        let slot = Slot::new(release(1, "app-v1", "stable"));
        let result = slot.promote(release(3, "app-v1", "slow"), |_| {
            slot.promote(release(2, "app-v1", "first"), |_| true).unwrap();
            true
        });
        assert_eq!(result, Err(Reject::Stale));
        assert_eq!(slot.acquire().loaded, "first");
    }
}
