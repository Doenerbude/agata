//! The paths of a command that have not started yet.

use std::borrow::Cow;

use agata_model::model::FlowIdx;

/// For each element that was left, the chosen flows that are still to follow.
/// The element that was left last goes first (ADR-0056 point 4).
///
/// A loop over an element with thousands of flows leaves millions of them. So
/// there is one entry per element, and it borrows the flows if all are chosen.
/// Lists of its own count, and are limited together.
#[derive(Default)]
pub(super) struct Paths<'a> {
    left: Vec<Rest<'a>>,
    /// The length of all lists that are not borrowed.
    owned: usize,
}

struct Rest<'a> {
    flows: Cow<'a, [FlowIdx]>,
    next: usize,
}

impl<'a> Paths<'a> {
    /// Adds the chosen flows of an element. Returns false if there would be more
    /// than `max` flows in lists that are not borrowed.
    #[must_use]
    pub(super) fn add(&mut self, flows: Cow<'a, [FlowIdx]>, max: usize) -> bool {
        if let Cow::Owned(flows) = &flows {
            if flows.len() > max.saturating_sub(self.owned) {
                return false;
            }
            self.owned += flows.len();
        }
        self.left.push(Rest { flows, next: 0 });
        true
    }

    /// Drops all flows that are still to follow.
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    /// The flow to follow now.
    pub(super) fn next(&mut self) -> Option<FlowIdx> {
        while let Some(rest) = self.left.last_mut() {
            if let Some(flow) = rest.flows.get(rest.next) {
                rest.next += 1;
                return Some(*flow);
            }
            if let Cow::Owned(flows) = &rest.flows {
                self.owned -= flows.len();
            }
            self.left.pop();
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(flows: &[u32]) -> Vec<FlowIdx> {
        flows.iter().copied().map(FlowIdx).collect()
    }

    #[test]
    fn the_last_element_goes_first_and_its_flows_in_order() {
        let all = list(&[1, 2]);
        let mut paths = Paths::default();
        assert!(paths.add(Cow::Borrowed(&all), 9));
        assert_eq!(paths.next(), Some(FlowIdx(1)));
        assert!(paths.add(Cow::Owned(list(&[3, 4])), 9));
        assert!(paths.add(Cow::Owned(Vec::new()), 9));
        let rest: Vec<_> = std::iter::from_fn(|| paths.next()).collect();
        assert_eq!(rest, list(&[3, 4, 2]));
    }

    /// NFR-15: the memory for paths is limited, also if a loop chooses some
    /// flows of an element again and again.
    #[test]
    fn only_lists_of_their_own_are_limited() {
        let all = list(&[0; 100]);
        let mut paths = Paths::default();
        assert!(paths.add(Cow::Borrowed(&all), 5));
        assert!(paths.add(Cow::Owned(list(&[1, 2, 3])), 5));
        assert!(!paths.add(Cow::Owned(list(&[4, 5, 6])), 5));
        assert!(paths.add(Cow::Owned(list(&[4, 5])), 5));
        // Lists that are done make room.
        for flow in [4, 5, 1, 2, 3, 0] {
            assert_eq!(paths.next(), Some(FlowIdx(flow)));
        }
        assert!(paths.add(Cow::Owned(list(&[1, 2, 3, 4, 5])), 5));
    }
}
