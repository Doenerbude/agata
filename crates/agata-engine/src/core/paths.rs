//! The paths of a command that have not started yet.

use std::borrow::Cow;

use agata_model::model::FlowIdx;
use uuid::Uuid;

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
    /// The scope of the element that was left; `None` is the process instance.
    scope: Option<Uuid>,
    flows: Cow<'a, [FlowIdx]>,
    next: usize,
}

impl<'a> Paths<'a> {
    /// Adds the chosen flows of an element in `scope`. Returns false if there would be more
    /// than `max` flows in lists that are not borrowed.
    #[must_use]
    pub(super) fn add(
        &mut self,
        flows: Cow<'a, [FlowIdx]>,
        scope: Option<Uuid>,
        max: usize,
    ) -> bool {
        if let Cow::Owned(flows) = &flows {
            if flows.len() > max.saturating_sub(self.owned) {
                return false;
            }
            self.owned += flows.len();
        }
        self.left.push(Rest {
            scope,
            flows,
            next: 0,
        });
        true
    }

    /// Drops the flows in the scopes that are canceled.
    pub(super) fn drop_in(&mut self, is_canceled: impl Fn(Option<Uuid>) -> bool) {
        self.left.retain(|rest| !is_canceled(rest.scope));
        let owned = self.left.iter().map(|rest| match &rest.flows {
            Cow::Owned(flows) => flows.len(),
            Cow::Borrowed(_) => 0,
        });
        self.owned = owned.sum();
    }

    /// The flow to follow now, and its scope.
    pub(super) fn next(&mut self) -> Option<(FlowIdx, Option<Uuid>)> {
        while let Some(rest) = self.left.last_mut() {
            if let Some(flow) = rest.flows.get(rest.next) {
                rest.next += 1;
                return Some((*flow, rest.scope));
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
        assert!(paths.add(Cow::Borrowed(&all), None, 9));
        assert_eq!(paths.next(), Some((FlowIdx(1), None)));
        assert!(paths.add(Cow::Owned(list(&[3, 4])), None, 9));
        assert!(paths.add(Cow::Owned(Vec::new()), None, 9));
        let rest: Vec<_> = std::iter::from_fn(|| paths.next()).collect();
        assert_eq!(rest, [3, 4, 2].map(|flow| (FlowIdx(flow), None)));
    }

    #[test]
    fn canceling_a_scope_drops_only_its_flows() {
        let all = list(&[1, 2]);
        let [inner, other] = [1, 2].map(|id| Some(Uuid::from_u128(id)));
        let mut paths = Paths::default();
        assert!(paths.add(Cow::Borrowed(&all), None, 5));
        assert!(paths.add(Cow::Owned(list(&[3, 4])), inner, 5));
        assert!(paths.add(Cow::Owned(list(&[5, 6])), other, 5));
        assert_eq!(paths.next(), Some((FlowIdx(5), other)));
        paths.drop_in(|scope| scope == inner);
        // The flows that are gone make room.
        assert!(!paths.add(Cow::Owned(list(&[7, 8, 9, 10])), None, 5));
        assert!(paths.add(Cow::Owned(list(&[7, 8, 9])), None, 5));
        let rest: Vec<_> = std::iter::from_fn(|| paths.next()).collect();
        let expected = [
            (7, None),
            (8, None),
            (9, None),
            (6, other),
            (1, None),
            (2, None),
        ];
        assert_eq!(rest, expected.map(|(flow, scope)| (FlowIdx(flow), scope)));
    }

    /// NFR-15: the memory for paths is limited, also if a loop chooses some
    /// flows of an element again and again.
    #[test]
    fn only_lists_of_their_own_are_limited() {
        let all = list(&[0; 100]);
        let mut paths = Paths::default();
        assert!(paths.add(Cow::Borrowed(&all), None, 5));
        assert!(paths.add(Cow::Owned(list(&[1, 2, 3])), None, 5));
        assert!(!paths.add(Cow::Owned(list(&[4, 5, 6])), None, 5));
        assert!(paths.add(Cow::Owned(list(&[4, 5])), None, 5));
        // Lists that are done make room.
        for flow in [4, 5, 1, 2, 3, 0] {
            assert_eq!(paths.next(), Some((FlowIdx(flow), None)));
        }
        assert!(paths.add(Cow::Owned(list(&[1, 2, 3, 4, 5])), None, 5));
    }
}
