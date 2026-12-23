//! A budget of memory that commands share (ADR-0064 point 6).

use std::sync::Arc;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// Memory is counted in blocks of this size, rounded up.
const BLOCK: usize = 1024;

/// Bytes that can be taken and are free again when the [`Room`] is dropped.
///
/// More than the whole budget counts as the whole: whoever needs that much runs
/// alone. This is how a node still loads an instance that was stored with a larger
/// budget.
#[derive(Debug, Clone)]
pub(super) struct Budget {
    blocks: Arc<Semaphore>,
    all: u32,
}

/// A part of a budget. One without blocks holds nothing.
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
        let permit = self.blocks.clone().acquire_many_owned(self.blocks(bytes));
        Room {
            permit: permit.await.ok(),
        }
    }

    /// Makes `room` large enough for `bytes`, if that is possible without waiting.
    /// `room` must be of this budget.
    pub(super) fn try_grow(&self, room: &mut Room, bytes: usize) -> bool {
        let missing = self.blocks(bytes).saturating_sub(room.blocks());
        if missing == 0 {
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
        (self.blocks() as usize).saturating_mul(BLOCK)
    }
}

#[cfg(test)]
mod tests {
    use std::future::poll_fn;
    use std::pin::pin;
    use std::task::Poll;

    use super::{BLOCK, Budget, Room};

    #[tokio::test]
    async fn room_is_free_again_when_it_is_dropped() {
        let budget = Budget::new(4 * BLOCK);
        let mut first = Room::default();
        assert!(budget.try_grow(&mut first, 2 * BLOCK + 1));
        assert_eq!(first.bytes(), 3 * BLOCK);
        assert!(budget.try_grow(&mut first, 1), "it has more");
        assert_eq!(first.bytes(), 3 * BLOCK);

        let mut second = Room::default();
        assert!(!budget.try_grow(&mut second, 2 * BLOCK));
        assert_eq!(second.bytes(), 0);
        assert!(budget.try_grow(&mut second, BLOCK));
        assert!(!budget.try_grow(&mut second, 2 * BLOCK));
        assert_eq!(second.bytes(), BLOCK, "it keeps what it has");
        drop(first);
        assert!(budget.try_grow(&mut second, 4 * BLOCK));
        drop(second);
        assert_eq!(budget.wait(4 * BLOCK).await.bytes(), 4 * BLOCK);
    }

    #[tokio::test]
    async fn more_than_everything_is_everything() {
        let budget = Budget::new(4 * BLOCK);
        let all = budget.wait(usize::MAX).await;
        assert_eq!(all.bytes(), 4 * BLOCK);
        assert!(!budget.try_grow(&mut Room::default(), 1));
        drop(all);
        assert!(budget.try_grow(&mut Room::default(), usize::MAX));
        assert_eq!(Budget::new(0).wait(1).await.bytes(), BLOCK);
        assert!(Budget::new(usize::MAX).try_grow(&mut Room::default(), 1 << 30));
    }

    /// Small parts must not keep a large one waiting forever.
    #[tokio::test]
    async fn nobody_overtakes_a_large_part_that_waits() {
        let budget = Budget::new(4 * BLOCK);
        let small = budget.wait(BLOCK).await;
        let mut large = pin!(budget.wait(4 * BLOCK));
        poll_fn(|context| {
            assert!(large.as_mut().poll(context).is_pending());
            Poll::Ready(())
        })
        .await;
        assert!(!budget.try_grow(&mut Room::default(), BLOCK));
        drop(small);
        assert!(!budget.try_grow(&mut Room::default(), BLOCK));
        assert_eq!(large.await.bytes(), 4 * BLOCK);
        assert!(budget.try_grow(&mut Room::default(), BLOCK));
    }
}
