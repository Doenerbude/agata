//! The functions that relate points and ranges (DMN 1.3 §10.3.4.11, table 78).
//!
//! An open end lies just inside its value: `(1` after 1 and `4)` before 4. With
//! that, each formula of the standard is a comparison of ends, and a point is
//! a range whose ends are both the point. A missing end, as in `(< 5)`, lies
//! beyond every value, as for `in`.

use std::cmp::Ordering;

use super::{Call, Failure, Function, Signature};
use crate::limits::LimitExceeded;
use crate::steps::{Answer, NoAnswer, both};
use crate::value::{Bound, Value};

const POINTS: Signature = Signature::required(&["point1", "point2"]);
const POINT_RANGE: Signature = Signature::required(&["point", "range"]);
const RANGE_POINT: Signature = Signature::required(&["range", "point"]);
const RANGES: Signature = Signature::required(&["range1", "range2"]);

/// By name, the second and the third differ only in the written order.
const ANY: &[Signature] = &[POINTS, POINT_RANGE, RANGE_POINT, RANGES];
const POINT_FIRST: &[Signature] = &[POINT_RANGE, RANGES];
const POINT_LAST: &[Signature] = &[RANGE_POINT, RANGES];
const ONLY_RANGES: &[Signature] = &[RANGES];
const SAME_KIND: &[Signature] = &[POINTS, RANGES];

pub(super) static FUNCTIONS: &[Function] = &[
    Function {
        name: "before",
        signatures: ANY,
        run: |arguments, call| relate(arguments, ANY, call, before),
    },
    Function {
        name: "after",
        signatures: ANY,
        run: |arguments, call| relate(arguments, ANY, call, |a, b, call| before(b, a, call)),
    },
    Function {
        name: "meets",
        signatures: ONLY_RANGES,
        run: |arguments, call| relate(arguments, ONLY_RANGES, call, meets),
    },
    Function {
        name: "met by",
        signatures: ONLY_RANGES,
        run: |arguments, call| relate(arguments, ONLY_RANGES, call, |a, b, call| meets(b, a, call)),
    },
    Function {
        name: "overlaps",
        signatures: ONLY_RANGES,
        run: |arguments, call| {
            relate(arguments, ONLY_RANGES, call, |a, b, call| {
                Ok(both(
                    compare(&a.end, &b.start, call, Ordering::is_ge)?,
                    compare(&a.start, &b.end, call, Ordering::is_le)?,
                ))
            })
        },
    },
    Function {
        name: "overlaps before",
        signatures: ONLY_RANGES,
        run: |arguments, call| relate(arguments, ONLY_RANGES, call, overlaps_before),
    },
    Function {
        name: "overlaps after",
        signatures: ONLY_RANGES,
        run: |arguments, call| {
            relate(arguments, ONLY_RANGES, call, |a, b, call| {
                overlaps_before(b, a, call)
            })
        },
    },
    Function {
        name: "finishes",
        signatures: POINT_FIRST,
        run: |arguments, call| relate(arguments, POINT_FIRST, call, finishes),
    },
    Function {
        name: "finished by",
        signatures: POINT_LAST,
        run: |arguments, call| {
            relate(arguments, POINT_LAST, call, |a, b, call| {
                finishes(b, a, call)
            })
        },
    },
    Function {
        name: "includes",
        signatures: POINT_LAST,
        run: |arguments, call| relate(arguments, POINT_LAST, call, includes),
    },
    Function {
        name: "during",
        signatures: POINT_FIRST,
        run: |arguments, call| {
            relate(arguments, POINT_FIRST, call, |a, b, call| {
                includes(b, a, call)
            })
        },
    },
    Function {
        name: "starts",
        signatures: POINT_FIRST,
        run: |arguments, call| relate(arguments, POINT_FIRST, call, starts),
    },
    Function {
        name: "started by",
        signatures: POINT_LAST,
        run: |arguments, call| relate(arguments, POINT_LAST, call, |a, b, call| starts(b, a, call)),
    },
    Function {
        name: "coincides",
        signatures: SAME_KIND,
        run: |arguments, call| {
            relate(arguments, SAME_KIND, call, |a, b, call| {
                let start = compare(&a.start, &b.start, call, Ordering::is_eq)?;
                if a.is_point {
                    return Ok(start);
                }
                let end = compare(&a.end, &b.end, call, Ordering::is_eq)?;
                Ok(both(start, end))
            })
        },
    },
];

/// A range, or a point as the range that holds only this point.
struct Span<'a> {
    start: End<'a>,
    end: End<'a>,
    is_point: bool,
}

struct End<'a> {
    /// `Less` if it lies before every value, as the start of `(< 5)`, and
    /// `Greater` if it lies after every value, as the end of `(> 5)`.
    far: Ordering,
    /// The value of the end. A far one has that of the other end, if there is
    /// one: it tells which values the range can be compared with.
    value: Option<&'a Value>,
    /// Where the end lies next to `value`: `Greater` for `(1`, `Less` for `4)`.
    side: Ordering,
}

impl<'a> Span<'a> {
    fn of(value: &'a Value) -> Self {
        let end = |bound: &'a Bound, other: &'a Bound, outwards: Ordering| {
            let (far, value, side) = match bound {
                Bound::Unbounded => (outwards, other.value(), Ordering::Equal),
                Bound::Included(value) => (Ordering::Equal, Some(value), Ordering::Equal),
                Bound::Excluded(value) => (Ordering::Equal, Some(value), outwards.reverse()),
            };
            End { far, value, side }
        };
        let point = || End {
            far: Ordering::Equal,
            value: Some(value),
            side: Ordering::Equal,
        };
        match value {
            Value::Range(range) => Self {
                start: end(range.start(), range.end(), Ordering::Less),
                end: end(range.end(), range.start(), Ordering::Greater),
                is_point: false,
            },
            _ => Self {
                start: point(),
                end: point(),
                is_point: true,
            },
        }
    }
}

type Relation = fn(&Span<'_>, &Span<'_>, &mut Call<'_>) -> Result<Answer, LimitExceeded>;

/// The relation of two arguments whose kinds one of the signatures has.
fn relate(
    arguments: &[Value],
    signatures: &[Signature],
    call: &mut Call<'_>,
    relation: Relation,
) -> Result<Value, Failure> {
    let [a, b] = arguments else {
        return Err(Failure::TYPE);
    };
    let (a, b) = (Span::of(a), Span::of(b));
    let accepted = signatures.iter().any(|signature| {
        let mut points = signature.parameters.iter().map(|p| p.starts_with("point"));
        points.next() == Some(a.is_point) && points.next() == Some(b.is_point)
    });
    if !accepted {
        return Err(Failure::TYPE);
    }
    match relation(&a, &b, call)? {
        Ok(answer) => Ok(answer.into()),
        Err(NoAnswer::Types) => Err(Failure::TYPE),
        Err(NoAnswer::Undecided(advice)) => Err(Failure::undecided(advice)),
    }
}

fn compare(
    a: &End<'_>,
    b: &End<'_>,
    call: &mut Call<'_>,
    test: fn(Ordering) -> bool,
) -> Result<Answer, LimitExceeded> {
    // Also for a far end: values that cannot be compared have no relation.
    let order = match (a.value, b.value) {
        (Some(a), Some(b)) => call.steps.order(a, b)?,
        (Some(only), None) | (None, Some(only)) => call.steps.order(only, only)?,
        (None, None) => Ok(Ordering::Equal),
    };
    Ok(order.map(|order| {
        let near = a.far.is_eq() && b.far.is_eq();
        let order = if near { order } else { Ordering::Equal };
        let far = a.far.cmp(&b.far);
        test(far.then(order).then(a.side.cmp(&b.side)))
    }))
}

fn before(a: &Span<'_>, b: &Span<'_>, call: &mut Call<'_>) -> Result<Answer, LimitExceeded> {
    compare(&a.end, &b.start, call, Ordering::is_lt)
}

fn meets(a: &Span<'_>, b: &Span<'_>, call: &mut Call<'_>) -> Result<Answer, LimitExceeded> {
    compare(&a.end, &b.start, call, Ordering::is_eq)
}

fn overlaps_before(
    a: &Span<'_>,
    b: &Span<'_>,
    call: &mut Call<'_>,
) -> Result<Answer, LimitExceeded> {
    let starts_first = compare(&a.start, &b.start, call, Ordering::is_lt)?;
    let touches = compare(&a.end, &b.start, call, Ordering::is_ge)?;
    let ends_first = compare(&a.end, &b.end, call, Ordering::is_le)?;
    Ok(both(both(starts_first, touches), ends_first))
}

/// A point finishes a range if it is the end, wherever the range starts.
fn finishes(a: &Span<'_>, b: &Span<'_>, call: &mut Call<'_>) -> Result<Answer, LimitExceeded> {
    let end = compare(&a.end, &b.end, call, Ordering::is_eq)?;
    if a.is_point {
        return Ok(end);
    }
    let start = compare(&a.start, &b.start, call, Ordering::is_ge)?;
    Ok(both(end, start))
}

/// A point starts a range if it is the start, wherever the range ends.
fn starts(a: &Span<'_>, b: &Span<'_>, call: &mut Call<'_>) -> Result<Answer, LimitExceeded> {
    let start = compare(&a.start, &b.start, call, Ordering::is_eq)?;
    if a.is_point {
        return Ok(start);
    }
    let end = compare(&a.end, &b.end, call, Ordering::is_le)?;
    Ok(both(start, end))
}

fn includes(a: &Span<'_>, b: &Span<'_>, call: &mut Call<'_>) -> Result<Answer, LimitExceeded> {
    let start = compare(&a.start, &b.start, call, Ordering::is_le)?;
    let end = compare(&a.end, &b.end, call, Ordering::is_ge)?;
    Ok(both(start, end))
}
