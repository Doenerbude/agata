//! Parallel joins (ENG-4, ADR-0057): one token on each incoming flow.
//!
//! A join has one waiting row for each round that is not complete, with the
//! flows that have arrived. A token goes to the first round without its flow, so
//! a round never has a flow that an earlier one still needs.

use std::cmp::Reverse;
use std::collections::{BTreeMap, VecDeque};

use agata_model::CompiledProcess;
use agata_model::model::{Behavior, Element, ElementIdx, FlowIdx, GatewayKind};
use uuid::Uuid;

use super::changes::RowChange;
use super::execute::{Cause, Run};
use super::state::{ElementInstance, InstanceState, Kind};

/// Nothing but joins waits in the instance, so nothing can ever move it. It can
/// only be canceled (ADR-0057 point 2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stuck {
    /// Every join that waits, once, in document order.
    pub joins: Vec<StuckJoin>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StuckJoin {
    /// The element instance of the first round that waits.
    pub id: Uuid,
    pub element: ElementIdx,
    /// The flows that this round still needs.
    pub missing: Vec<FlowIdx>,
}

/// The joins that wait, by element.
pub(super) type Joins = BTreeMap<ElementIdx, Rounds>;

/// The rounds of one join. The state has the same, but finding a round there
/// would take a search through all that waits, for each token.
pub(super) struct Rounds {
    /// The element instances, the first round first.
    ids: VecDeque<Uuid>,
    /// For each incoming flow, in their order, how many rounds have its token.
    /// These are always the first ones.
    delivered: Vec<usize>,
}

impl Rounds {
    fn new(incoming: &[FlowIdx]) -> Self {
        Self {
            ids: VecDeque::new(),
            delivered: vec![0; incoming.len()],
        }
    }
}

/// Whether the element waits for several paths.
pub(super) fn is_join(element: &Element) -> bool {
    matches!(element.behavior, Behavior::Gateway(GatewayKind::Parallel))
        && element.incoming.len() > 1
}

/// Finds the joins in `state`. An error is the element of one whose arrivals
/// the core cannot have left like this.
fn load(process: &CompiledProcess, state: &InstanceState) -> Result<Joins, ElementIdx> {
    let mut waiting: BTreeMap<ElementIdx, Vec<(Uuid, &[FlowIdx])>> = BTreeMap::new();
    for (id, instance) in &state.elements {
        if let Kind::Join { arrivals } = &instance.kind {
            let rows = waiting.entry(instance.element).or_default();
            rows.push((*id, arrivals));
        }
    }
    let mut joins = Joins::new();
    for (idx, mut rows) in waiting {
        let element = process.get_element(idx).filter(|e| is_join(e)).ok_or(idx)?;
        let incoming = element.incoming.as_slice();
        // An earlier round has all flows of a later one. Rounds with the same
        // flows are the same.
        rows.sort_by_key(|(_, arrivals)| Reverse(arrivals.len()));
        let mut rounds = Rounds::new(incoming);
        for (round, (id, arrivals)) in rows.into_iter().enumerate() {
            if arrivals.is_empty() || arrivals.len() >= incoming.len() {
                return Err(idx);
            }
            for flow in arrivals {
                let place = incoming.binary_search(flow).map_err(|_| idx)?;
                // Neither twice in this round nor missing in an earlier one.
                if rounds.delivered[place] != round {
                    return Err(idx);
                }
                rounds.delivered[place] += 1;
            }
            rounds.ids.push_back(id);
        }
        joins.insert(idx, rounds);
    }
    Ok(joins)
}

/// Whether the core can have left the arrivals at every join like this. An error
/// is the element of one where it cannot.
pub(crate) fn check_joins(
    process: &CompiledProcess,
    state: &InstanceState,
) -> Result<(), ElementIdx> {
    load(process, state).map(|_| ())
}

impl Run<'_> {
    /// Loads the joins once per command, when they are needed first.
    fn load_joins(&mut self) -> Result<&mut Joins, Cause> {
        let joins = match self.joins.take() {
            Some(joins) => joins,
            None => {
                let process = self.definition.process();
                load(process, &self.state).map_err(|idx| {
                    self.current = process.get_element(idx).map(|_| idx);
                    Cause::DamagedJoin
                })?
            }
        };
        Ok(self.joins.insert(joins))
    }

    /// Brings the token of the flow `arrived_by` to the join `idx`. The element
    /// starts with the first token of a round and ends with the last one.
    pub(super) fn arrive_at_join(
        &mut self,
        idx: ElementIdx,
        arrived_by: Option<FlowIdx>,
    ) -> Result<(), Cause> {
        let incoming = self.definition.process().element(idx).incoming.as_slice();
        let found = arrived_by.and_then(|flow| Some((flow, incoming.binary_search(&flow).ok()?)));
        let (flow, place) = found.ok_or(Cause::DamagedJoin)?;
        let new_id = self.ctx.new_id;
        let joins = self.load_joins()?;
        let rounds = joins.entry(idx).or_insert_with(|| Rounds::new(incoming));
        let round = rounds.delivered[place];
        rounds.delivered[place] += 1;
        let Some(id) = rounds.ids.get(round).copied() else {
            let id = new_id();
            rounds.ids.push_back(id);
            self.begin(idx, id)?;
            let arrivals = vec![flow];
            return self.wait(idx, id, Kind::Join { arrivals });
        };
        // The token that completes the round does not wait, so it needs no room.
        if self.arrivals(id) + 1 < incoming.len() {
            return self.add_arrival(id, flow);
        }
        // This is the first round: an earlier one would have all these flows, so
        // it would be complete, too.
        if let Some(rounds) = self.load_joins()?.get_mut(&idx) {
            rounds.ids.pop_front();
            for count in &mut rounds.delivered {
                *count -= 1;
            }
        }
        self.leave(idx, id)
    }

    /// How many tokens have arrived at the join `id`.
    fn arrivals(&self, id: Uuid) -> usize {
        let instance = self.state.elements.get(&id);
        instance.map_or(0, ElementInstance::paths)
    }

    /// Adds a token to a join that goes on waiting. Its row is copied only once
    /// per command.
    fn add_arrival(&mut self, id: Uuid, flow: FlowIdx) -> Result<(), Cause> {
        self.add_waiting_path()?;
        let changed = self.changes.elements.get_mut(&id);
        let is_copied = changed.is_some();
        let row = match changed {
            Some(RowChange::Insert(row) | RowChange::Update(row)) => Some(row),
            Some(RowChange::Delete) | None => None,
        };
        let waiting = self.state.elements.get_mut(&id);
        for instance in row.into_iter().chain(waiting) {
            if let Kind::Join { arrivals } = &mut instance.kind {
                arrivals.push(flow);
            }
        }
        if is_copied {
            return self.charge(self.flow_id_len(flow));
        }
        let waiting = self.state.elements.get(&id);
        self.charge(waiting.map_or(0, |instance| self.arrivals_len(&instance.kind)))?;
        if let Some(instance) = self.state.elements.get(&id) {
            RowChange::Update(instance.clone()).add_to(&mut self.changes.elements, id);
        }
        Ok(())
    }

    /// What the tokens at a join count: its row has the IDs of their flows.
    pub(super) fn arrivals_len(&self, kind: &Kind) -> usize {
        match kind {
            Kind::Join { arrivals } => arrivals.iter().map(|flow| self.flow_id_len(*flow)).sum(),
            _ => 0,
        }
    }

    fn flow_id_len(&self, flow: FlowIdx) -> usize {
        let flow = self.definition.process().get_flow(flow);
        flow.map_or(0, |flow| flow.id.len())
    }

    /// The joins that wait, if nothing else does.
    pub(super) fn stuck(&mut self) -> Result<Option<Stuck>, Cause> {
        let mut elements = self.state.elements.values();
        if !elements.all(|instance| matches!(instance.kind, Kind::Join { .. })) {
            return Ok(None);
        }
        let process = self.definition.process();
        let joins: Vec<_> = self
            .load_joins()?
            .iter()
            .filter_map(|(idx, rounds)| {
                let incoming = process.element(*idx).incoming.iter();
                Some(StuckJoin {
                    id: *rounds.ids.front()?,
                    element: *idx,
                    missing: incoming
                        .zip(&rounds.delivered)
                        .filter(|(_, count)| **count == 0)
                        .map(|(flow, _)| *flow)
                        .collect(),
                })
            })
            .collect();
        Ok((!joins.is_empty()).then_some(Stuck { joins }))
    }
}
