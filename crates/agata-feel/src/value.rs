//! FEEL values.

use std::fmt;
use std::sync::Arc;

use crate::number::Number;
use crate::temporal::{Date, DateTime, DaysTimeDuration, Time, YearsMonthsDuration};

/// A FEEL value. Cloning is cheap: large values are shared.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Value {
    Null,
    Boolean(bool),
    Number(Number),
    String(Arc<str>),
    Date(Date),
    Time(Time),
    DateTime(DateTime),
    DaysTimeDuration(DaysTimeDuration),
    YearsMonthsDuration(YearsMonthsDuration),
    List(List),
    Context(Context),
    Range(Arc<Range>),
}

impl Value {
    /// The FEEL name of the value's type.
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::Null => "null",
            Self::Boolean(_) => "boolean",
            Self::Number(_) => "number",
            Self::String(_) => "string",
            Self::Date(_) => "date",
            Self::Time(_) => "time",
            Self::DateTime(_) => "date and time",
            Self::DaysTimeDuration(_) => "days and time duration",
            Self::YearsMonthsDuration(_) => "years and months duration",
            Self::List(_) => "list",
            Self::Context(_) => "context",
            Self::Range(_) => "range",
        }
    }

    /// Nesting depth: 0 for a scalar.
    pub(crate) fn depth(&self) -> u32 {
        match self {
            Self::List(l) => l.0.size.depth,
            Self::Context(c) => c.0.size.depth,
            Self::Range(r) => r.size.depth,
            _ => 0,
        }
    }

    /// Logical size in bytes, counting shared parts every time.
    pub(crate) fn weight(&self) -> u64 {
        match self {
            Self::String(s) => BASE_WEIGHT.saturating_add(s.len() as u64),
            Self::List(l) => l.0.size.weight,
            Self::Context(c) => c.0.size.weight,
            Self::Range(r) => r.size.weight,
            _ => BASE_WEIGHT,
        }
    }
}

/// The weight of a value without its contents.
pub(crate) const BASE_WEIGHT: u64 = 16;

/// Depth and weight, computed once when a value is built (ADR-0037).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Size {
    depth: u32,
    weight: u64,
}

impl Size {
    fn of<'a>(children: impl IntoIterator<Item = &'a Value>) -> Self {
        let mut size = Self {
            depth: 0,
            weight: BASE_WEIGHT,
        };
        for child in children {
            size.depth = size.depth.max(child.depth());
            size.weight = size.weight.saturating_add(child.weight());
        }
        size.depth = size.depth.saturating_add(1);
        size
    }
}

impl From<bool> for Value {
    fn from(value: bool) -> Self {
        Self::Boolean(value)
    }
}

impl From<i64> for Value {
    fn from(value: i64) -> Self {
        Self::Number(value.into())
    }
}

impl From<Number> for Value {
    fn from(value: Number) -> Self {
        Self::Number(value)
    }
}

impl From<&str> for Value {
    fn from(value: &str) -> Self {
        Self::String(value.into())
    }
}

impl From<Date> for Value {
    fn from(value: Date) -> Self {
        Self::Date(value)
    }
}

impl From<Time> for Value {
    fn from(value: Time) -> Self {
        Self::Time(value)
    }
}

impl From<DateTime> for Value {
    fn from(value: DateTime) -> Self {
        Self::DateTime(value)
    }
}

impl From<DaysTimeDuration> for Value {
    fn from(value: DaysTimeDuration) -> Self {
        Self::DaysTimeDuration(value)
    }
}

impl From<YearsMonthsDuration> for Value {
    fn from(value: YearsMonthsDuration) -> Self {
        Self::YearsMonthsDuration(value)
    }
}

impl From<List> for Value {
    fn from(value: List) -> Self {
        Self::List(value)
    }
}

impl From<Context> for Value {
    fn from(value: Context) -> Self {
        Self::Context(value)
    }
}

/// An immutable, shared list.
#[derive(Clone, PartialEq)]
pub struct List(Arc<ListInner>);

#[derive(Clone, PartialEq)]
struct ListInner {
    items: Vec<Value>,
    size: Size,
}

impl List {
    pub fn new(items: impl IntoIterator<Item = Value>) -> Self {
        let items: Vec<_> = items.into_iter().collect();
        let size = Size::of(&items);
        Self(Arc::new(ListInner { items, size }))
    }

    pub fn items(&self) -> &[Value] {
        &self.0.items
    }

    /// Appends in place if nothing else holds the list, and copies it first
    /// otherwise; [`Self::is_shared`] tells which.
    pub(crate) fn push(&mut self, item: Value) {
        let inner = Arc::make_mut(&mut self.0);
        inner.size.depth = inner.size.depth.max(item.depth().saturating_add(1));
        inner.size.weight = inner.size.weight.saturating_add(item.weight());
        inner.items.push(item);
    }

    pub(crate) fn is_shared(&self) -> bool {
        Arc::strong_count(&self.0) > 1
    }
}

impl fmt::Debug for List {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.items()).finish()
    }
}

/// An immutable, shared context: entries in insertion order.
#[derive(Clone)]
pub struct Context(Arc<ContextInner>);

struct ContextInner {
    entries: Vec<(Arc<str>, Value)>,
    /// Indexes into `entries`, sorted by key.
    by_key: Vec<u32>,
    size: Size,
}

impl Context {
    /// If a key appears twice, its last value wins at its first position.
    pub fn new(entries: impl IntoIterator<Item = (Arc<str>, Value)>) -> Self {
        let entries = entries.into_iter();
        // Exact in most cases: many small contexts would waste much otherwise.
        let mut unique: Vec<(Arc<str>, Value)> = Vec::with_capacity(entries.size_hint().0);
        let mut position = std::collections::HashMap::<Arc<str>, usize>::new();
        for (key, value) in entries {
            match position.get(&key) {
                Some(&i) => unique[i].1 = value,
                None => {
                    position.insert(key.clone(), unique.len());
                    unique.push((key, value));
                }
            }
        }
        let mut by_key: Vec<u32> = (0..).take(unique.len()).collect();
        by_key.sort_by(|a, b| unique[*a as usize].0.cmp(&unique[*b as usize].0));
        let mut size = Size::of(unique.iter().map(|(_, v)| v));
        for (key, _) in &unique {
            size.weight = size.weight.saturating_add(BASE_WEIGHT + key.len() as u64);
        }
        Self(Arc::new(ContextInner {
            entries: unique,
            by_key,
            size,
        }))
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        let inner = &*self.0;
        let i = inner
            .by_key
            .binary_search_by(|i| (*inner.entries[*i as usize].0).cmp(key))
            .ok()?;
        Some(&inner.entries[inner.by_key[i] as usize].1)
    }

    pub fn entries(&self) -> &[(Arc<str>, Value)] {
        &self.0.entries
    }
}

/// The order of entries does not matter.
impl PartialEq for Context {
    fn eq(&self, other: &Self) -> bool {
        self.entries().len() == other.entries().len()
            && self.entries().iter().all(|(k, v)| other.get(k) == Some(v))
    }
}

impl fmt::Debug for Context {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map()
            .entries(self.entries().iter().map(|(k, v)| (k, v)))
            .finish()
    }
}

/// One end of a [`Range`].
#[derive(Debug, Clone, PartialEq)]
pub enum Bound {
    /// No bound, as on the left of `(< 10)`. Not the same as a `null` value.
    Unbounded,
    Included(Value),
    Excluded(Value),
}

impl Bound {
    pub fn value(&self) -> Option<&Value> {
        match self {
            Self::Unbounded => None,
            Self::Included(v) | Self::Excluded(v) => Some(v),
        }
    }
}

/// A range such as `[1..10)`.
#[derive(Debug, Clone, PartialEq)]
pub struct Range {
    start: Bound,
    end: Bound,
    size: Size,
}

impl Range {
    pub fn new(start: Bound, end: Bound) -> Self {
        let size = Size::of(start.value().into_iter().chain(end.value()));
        Self { start, end, size }
    }

    pub fn start(&self) -> &Bound {
        &self.start
    }

    pub fn end(&self) -> &Bound {
        &self.end
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_lookup_order_and_duplicates() {
        let c = Context::new([
            ("b".into(), Value::from(1)),
            ("a".into(), Value::from(2)),
            ("b".into(), Value::from(3)),
        ]);
        assert_eq!(c.get("b"), Some(&Value::from(3)));
        assert_eq!(c.get("a"), Some(&Value::from(2)));
        assert_eq!(c.get("c"), None);
        let keys: Vec<_> = c.entries().iter().map(|(k, _)| &**k).collect();
        assert_eq!(keys, ["b", "a"]);
        let same = Context::new([("a".into(), Value::from(2)), ("b".into(), Value::from(3))]);
        assert_eq!(c, same);
    }

    /// ADR-0037: sharing does not hide the size.
    #[test]
    fn weight_counts_shared_parts_every_time() {
        let mut value = Value::from("x");
        for _ in 0..60 {
            value = List::new([value.clone(), value]).into();
        }
        assert_eq!(value.depth(), 60);
        assert!(value.weight() > 1 << 60);
        for _ in 0..10 {
            value = List::new([value.clone(), value]).into();
        }
        assert_eq!(value.weight(), u64::MAX);
    }
}
