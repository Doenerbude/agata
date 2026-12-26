//! A budget of memory that commands share (ADR-0064 point 6).

use std::sync::Arc;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// Memory is counted in blocks of this size, rounded up.
const BLOCK: usize = 1024;

/// Whoever needs at most this much never waits and takes nothing: the number of
/// database slots limits how many there are. So large instances cannot hold up
/// small ones.
pub(super) const SMALL: usize = 256 * 1024;

/// Bytes that can be taken and are free again when the [`Room`] is dropped.
///
/// Parts of more than a quarter are large. Together they get at most three
/// quarters, so there is always something left for the others. A part that needs
/// more than that gets all of it, and no other large one runs at the same time.
#[derive(Debug, Clone)]
pub(super) struct Budget {
    blocks: Arc<Semaphore>,
    /// The blocks that large parts can have.
    large_blocks: Arc<Semaphore>,
    quarter: u32,
    most: u32,
}

/// A part of a budget. One without blocks is [`SMALL`].
#[derive(Debug, Default)]
pub(super) struct Room {
    permit: Option<OwnedSemaphorePermit>,
    /// As many blocks as `permit`, if the part is large.
    large: Option<OwnedSemaphorePermit>,
}

impl Budget {
    /// At least one block, and at most 4 TiB.
    pub(super) fn new(bytes: usize) -> Self {
        let all = u32::try_from(bytes / BLOCK).unwrap_or(u32::MAX).max(1);
        // On a computer with 32 bits, a semaphore has fewer places.
        let all = all.min(u32::try_from(Semaphore::MAX_PERMITS).unwrap_or(u32::MAX));
        let quarter = all / 4;
        let most = all - quarter;
        Self {
            blocks: Arc::new(Semaphore::new(all as usize)),
            large_blocks: Arc::new(Semaphore::new(most as usize)),
            quarter,
            most,
        }
    }

    fn blocks(&self, bytes: usize) -> u32 {
        u32::try_from(bytes.div_ceil(BLOCK)).map_or(self.most, |blocks| blocks.min(self.most))
    }

    /// Waits until there is room for `bytes`. The first one that waits is the
    /// first one to get it, and nobody but small and medium parts gets room before,
    /// so a large part comes at some time, too.
    pub(super) async fn wait(&self, bytes: usize) -> Room {
        if bytes <= SMALL {
            return Room::default();
        }
        let blocks = self.blocks(bytes);
        let mut large = None;
        if blocks > self.quarter {
            // Whoever has `blocks` never waits for this, so it is no circle.
            large = self
                .large_blocks
                .clone()
                .acquire_many_owned(blocks)
                .await
                .ok();
        }
        let permit = self.blocks.clone().acquire_many_owned(blocks).await.ok();
        Room { permit, large }
    }

    /// Makes `room` large enough for `bytes`, if that is possible without waiting.
    /// `room` must be of this budget.
    pub(super) fn try_grow(&self, room: &mut Room, bytes: usize) -> bool {
        let blocks = self.blocks(bytes);
        if bytes <= room.bytes() || blocks <= count(&room.permit) {
            return true;
        }
        let mut large = None;
        if blocks > self.quarter {
            let missing = blocks - count(&room.large);
            let Ok(more) = self.large_blocks.clone().try_acquire_many_owned(missing) else {
                return false;
            };
            large = Some(more);
        }
        let missing = blocks - count(&room.permit);
        let Ok(more) = self.blocks.clone().try_acquire_many_owned(missing) else {
            return false;
        };
        add(&mut room.permit, Some(more));
        add(&mut room.large, large);
        true
    }
}

fn count(permit: &Option<OwnedSemaphorePermit>) -> u32 {
    let blocks = permit.as_ref().map_or(0, |permit| permit.num_permits());
    u32::try_from(blocks).unwrap_or(u32::MAX)
}

fn add(permit: &mut Option<OwnedSemaphorePermit>, more: Option<OwnedSemaphorePermit>) {
    match (permit.as_mut(), more) {
        (Some(permit), Some(more)) => permit.merge(more),
        (None, more) => *permit = more,
        (Some(_), None) => {}
    }
}

impl Room {
    pub(super) fn bytes(&self) -> usize {
        (count(&self.permit) as usize)
            .saturating_mul(BLOCK)
            .max(SMALL)
    }
}

#[cfg(test)]
mod tests {
    use std::pin::{Pin, pin};
    use std::task::{Context, Waker};

    use super::{Budget, Room, SMALL, count};

    fn is_ready(future: Pin<&mut impl Future>) -> bool {
        future
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_ready()
    }

    #[tokio::test]
    async fn room_is_free_again_when_it_is_dropped() {
        let budget = Budget::new(16 * SMALL);
        for _ in 0..3 {
            let mut first = Room::default();
            assert!(budget.try_grow(&mut first, 3 * SMALL));
            assert!(
                budget.try_grow(&mut first, 7 * SMALL + 1),
                "now it is large"
            );
            assert!(budget.try_grow(&mut first, 1), "it has more");
            assert_eq!(first.bytes(), 7 * SMALL + 1024);

            let mut second = Room::default();
            assert!(!budget.try_grow(&mut second, 5 * SMALL));
            assert!(budget.try_grow(&mut second, 4 * SMALL), "it is not large");
            assert!(!budget.try_grow(&mut second, 5 * SMALL));
            assert_eq!(second.bytes(), 4 * SMALL, "it keeps what it has");
            drop(first);
            assert!(budget.try_grow(&mut second, 12 * SMALL));
            drop(second);
            assert_eq!(budget.wait(12 * SMALL).await.bytes(), 12 * SMALL);
        }
    }

    #[tokio::test]
    async fn more_than_large_parts_can_have_is_all_of_that() {
        let budget = Budget::new(16 * SMALL);
        let mut all = budget.wait(usize::MAX).await;
        assert_eq!(all.bytes(), 12 * SMALL);
        assert!(budget.try_grow(&mut all, usize::MAX));
        assert!(!budget.try_grow(&mut Room::default(), 5 * SMALL));
        drop(all);
        assert!(budget.try_grow(&mut Room::default(), usize::MAX));
        assert_eq!(count(&Budget::new(0).wait(usize::MAX).await.permit), 1);
        assert!(Budget::new(usize::MAX).try_grow(&mut Room::default(), 1 << 30));
    }

    /// Large parts go in their order. Parts of medium size go on meanwhile, and small
    /// ones never wait.
    #[tokio::test]
    async fn large_parts_stop_no_others() {
        let budget = Budget::new(16 * SMALL);
        let first = budget.wait(12 * SMALL).await;
        let mut second = pin!(budget.wait(12 * SMALL));
        let mut third = pin!(budget.wait(5 * SMALL));
        assert!(!is_ready(second.as_mut()));
        assert!(!is_ready(third.as_mut()));
        let medium = budget.wait(4 * SMALL).await;
        assert!(!budget.try_grow(&mut Room::default(), SMALL + 1));
        assert!(budget.try_grow(&mut Room::default(), SMALL));
        drop(medium);
        drop(first);
        assert!(!is_ready(third.as_mut()), "the second one is first");
        drop(second.await);
        assert_eq!(third.await.bytes(), 5 * SMALL);
    }
}
