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
/// More than the whole budget counts as the whole: whoever needs that much runs
/// alone, apart from [`SMALL`] parts. This is how a node still loads an instance
/// that was stored with a larger budget.
#[derive(Debug, Clone)]
pub(super) struct Budget {
    blocks: Arc<Semaphore>,
    all: u32,
}

/// A part of a budget. One without blocks is [`SMALL`].
#[derive(Debug, Default)]
pub(super) struct Room {
    permit: Option<OwnedSemaphorePermit>,
}

impl Budget {
    /// At least one block, and at most 4 TiB.
    pub(super) fn new(bytes: usize) -> Self {
        let all = u32::try_from(bytes / BLOCK).unwrap_or(u32::MAX).max(1);
        // On a computer with 32 bits, a semaphore has fewer places.
        let all = all.min(u32::try_from(Semaphore::MAX_PERMITS).unwrap_or(u32::MAX));
        Self {
            blocks: Arc::new(Semaphore::new(all as usize)),
            all,
        }
    }

    fn blocks(&self, bytes: usize) -> u32 {
        u32::try_from(bytes.div_ceil(BLOCK)).map_or(self.all, |blocks| blocks.min(self.all))
    }

    /// Waits until there is room for `bytes`. The first one that waits is the
    /// first one to get it, and nobody else gets room before, so a large part
    /// comes at some time, too.
    pub(super) async fn wait(&self, bytes: usize) -> Room {
        if bytes <= SMALL {
            return Room::default();
        }
        let permit = self.blocks.clone().acquire_many_owned(self.blocks(bytes));
        Room {
            permit: permit.await.ok(),
        }
    }

    /// Makes `room` large enough for `bytes`, if that is possible without waiting.
    /// `room` must be of this budget.
    pub(super) fn try_grow(&self, room: &mut Room, bytes: usize) -> bool {
        if bytes <= room.bytes() {
            return true;
        }
        let missing = self.blocks(bytes).saturating_sub(room.blocks());
        if missing == 0 {
            // It has the whole budget.
            return true;
        }
        let Ok(more) = self.blocks.clone().try_acquire_many_owned(missing) else {
            return false;
        };
        match &mut room.permit {
            Some(permit) => permit.merge(more),
            None => room.permit = Some(more),
        }
        true
    }
}

impl Room {
    fn blocks(&self) -> u32 {
        let blocks = self
            .permit
            .as_ref()
            .map_or(0, |permit| permit.num_permits());
        u32::try_from(blocks).unwrap_or(u32::MAX)
    }

    pub(super) fn bytes(&self) -> usize {
        (self.blocks() as usize).saturating_mul(BLOCK).max(SMALL)
    }
}

#[cfg(test)]
mod tests {
    use std::future::poll_fn;
    use std::pin::pin;
    use std::task::Poll;

    use super::{BLOCK, Budget, Room, SMALL};

    #[tokio::test]
    async fn room_is_free_again_when_it_is_dropped() {
        let budget = Budget::new(4 * SMALL);
        let mut first = Room::default();
        assert!(budget.try_grow(&mut first, 2 * SMALL + 1));
        assert_eq!(first.bytes(), 2 * SMALL + BLOCK);
        assert!(budget.try_grow(&mut first, 1), "it has more");
        assert_eq!(first.bytes(), 2 * SMALL + BLOCK);

        let mut second = Room::default();
        assert!(!budget.try_grow(&mut second, 2 * SMALL));
        assert!(budget.try_grow(&mut second, SMALL + 1));
        assert!(!budget.try_grow(&mut second, 2 * SMALL));
        assert_eq!(second.bytes(), SMALL + BLOCK, "it keeps what it has");
        drop(first);
        assert!(budget.try_grow(&mut second, 4 * SMALL));
        drop(second);
        assert_eq!(budget.wait(4 * SMALL).await.bytes(), 4 * SMALL);
    }

    #[tokio::test]
    async fn more_than_everything_is_everything() {
        let budget = Budget::new(4 * SMALL);
        let all = budget.wait(usize::MAX).await;
        assert_eq!(all.bytes(), 4 * SMALL);
        assert!(!budget.try_grow(&mut Room::default(), SMALL + 1));
        drop(all);
        assert!(budget.try_grow(&mut Room::default(), usize::MAX));
        assert_eq!(Budget::new(0).wait(usize::MAX).await.blocks(), 1);
        assert!(Budget::new(usize::MAX).try_grow(&mut Room::default(), 1 << 30));
    }

    /// Those of medium size must not keep a large one waiting forever, and a large
    /// one never stops a small one.
    #[tokio::test]
    async fn only_small_parts_overtake_a_large_one_that_waits() {
        let budget = Budget::new(4 * SMALL);
        let medium = budget.wait(2 * SMALL).await;
        let mut large = pin!(budget.wait(4 * SMALL));
        poll_fn(|context| {
            assert!(large.as_mut().poll(context).is_pending());
            Poll::Ready(())
        })
        .await;
        assert!(!budget.try_grow(&mut Room::default(), SMALL + 1));
        assert!(budget.try_grow(&mut Room::default(), SMALL));
        drop(medium);
        assert!(!budget.try_grow(&mut Room::default(), SMALL + 1));
        let large = large.await;
        assert_eq!(large.bytes(), 4 * SMALL);
        let small = budget.wait(SMALL).await;
        assert_eq!(small.bytes(), SMALL);
        assert!(budget.try_grow(&mut Room::default(), 1));
    }
}
