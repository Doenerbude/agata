//! How many threads of a node compute at once (ADR-0064 point 5).

use std::sync::Arc;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// The computing slots of a node. Commands, deployments and the loading of
/// definitions share them, so clones have the same slots.
///
/// Whoever holds one never waits for another command, only for the database.
#[derive(Debug, Clone)]
pub struct ComputingSlots {
    slots: Arc<Semaphore>,
    count: usize,
}

impl ComputingSlots {
    /// At least one.
    pub fn new(count: usize) -> Self {
        let count = count.clamp(1, Semaphore::MAX_PERMITS);
        Self {
            slots: Arc::new(Semaphore::new(count)),
            count,
        }
    }

    /// How many there are, free or not.
    pub(super) fn count(&self) -> usize {
        self.count
    }

    /// Waits for a slot, in the order of the callers. It is free again when the
    /// result is dropped. `None` never happens: nobody closes the slots.
    pub(super) async fn acquire(&self) -> Option<OwnedSemaphorePermit> {
        self.slots.clone().acquire_owned().await.ok()
    }
}

/// One slot for each core, and at least two: a slow command must not stop all
/// others.
impl Default for ComputingSlots {
    fn default() -> Self {
        Self::new(std::thread::available_parallelism().map_or(2, |cores| cores.get().max(2)))
    }
}

#[cfg(test)]
mod tests {
    use super::ComputingSlots;

    #[tokio::test]
    async fn clones_share_their_slots_and_there_is_always_one() {
        let slots = ComputingSlots::new(0);
        let slot = slots.acquire().await.expect("a slot");
        assert_eq!(slots.clone().slots.available_permits(), 0);
        drop(slot);
        assert_eq!(slots.slots.available_permits(), 1);
        assert!(ComputingSlots::default().count() >= 2);
    }
}
