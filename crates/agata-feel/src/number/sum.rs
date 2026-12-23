//! Sums and what follows from them. They are exact until the one rounding to
//! 34 digits at the end (ADR-0034).

use std::collections::BTreeMap;

use bigdecimal::num_bigint::BigInt;
use bigdecimal::{BigDecimal, One, Signed, Zero};

use super::math::ten_to;
use super::{Number, round};

/// Digits of a quotient before it is rounded to 34. A further digit tells
/// whether anything was cut off, so a tie is never wrong.
const QUOTIENT_DIGITS: i64 = 80;
/// Precision of intermediate results in [`product`].
const PRODUCT_PRECISION: u64 = 100;

/// An exact sum. Numbers of the same scale are added up on their own, so that
/// one that is far away does not make every addition long.
#[derive(Default)]
struct Sum {
    by_scale: BTreeMap<i64, BigInt>,
}

impl Sum {
    fn add(&mut self, digits: &BigInt, scale: i64) {
        if !digits.is_zero() {
            *self.by_scale.entry(scale).or_default() += digits;
        }
    }

    /// The digits and the scale of the sum.
    fn total(&self) -> (BigInt, i64) {
        let mut total = BigInt::zero();
        let mut at = None;
        for (&scale, digits) in &self.by_scale {
            if let Some(at) = at {
                total *= ten_to(scale - at);
            }
            total += digits;
            at = Some(scale);
        }
        (total, at.unwrap_or(0))
    }
}

/// How far the scales of the numbers are apart, and how many there are. This
/// decides the work of a sum besides that for each number.
pub(crate) fn scales(numbers: &[&Number]) -> (usize, usize) {
    let scales: std::collections::BTreeSet<_> = numbers
        .iter()
        .filter(|n| !n.is_zero())
        .map(|n| n.0.as_bigint_and_exponent().1)
        .collect();
    let span = match (scales.first(), scales.last()) {
        (Some(first), Some(last)) => usize::try_from(last - first).unwrap_or(usize::MAX),
        _ => 0,
    };
    (span, scales.len())
}

/// The sum, divided by `divisor`. `None` if it is too large, or for 0.
pub(crate) fn sum(numbers: &[&Number], divisor: usize) -> Option<Number> {
    let mut sum = Sum::default();
    for number in numbers {
        let (digits, scale) = number.0.as_bigint_and_exponent();
        sum.add(&digits, scale);
    }
    if divisor == 0 {
        return None;
    }
    let (digits, scale) = sum.total();
    if digits.is_zero() {
        return Some(Number::zero());
    }
    Number::new(rounded_later(digits, scale, BigInt::from(divisor)))
}

/// `dividend / divisor` for a divisor that is not 0, to be rounded to 34
/// digits: it is on the same side of every tie as the exact quotient.
pub(super) fn divided(dividend: &BigDecimal, divisor: &BigDecimal) -> BigDecimal {
    let (mut digits, scale) = dividend.as_bigint_and_exponent();
    let (mut by, by_scale) = divisor.as_bigint_and_exponent();
    if by.is_negative() {
        (digits, by) = (-digits, -by);
    }
    rounded_later(digits, scale - by_scale, by)
}

/// The quotient with a last digit that tells whether anything was cut off.
/// `divisor` is positive.
fn rounded_later(digits: BigInt, scale: i64, divisor: BigInt) -> BigDecimal {
    let (quotient, scale, rest) = quotient(digits, scale, divisor, false);
    BigDecimal::new(quotient * 10 + rest, scale + 1)
}

/// The standard deviation of a sample. `None` for fewer than two numbers.
pub(crate) fn stddev(numbers: &[&Number]) -> Option<Number> {
    if numbers.len() < 2 {
        return None;
    }
    let (mut sum, mut squares) = (Sum::default(), Sum::default());
    for number in numbers {
        let (digits, scale) = number.0.as_bigint_and_exponent();
        squares.add(&(&digits * &digits), 2 * scale);
        sum.add(&digits, scale);
    }
    // (n * Σx² - (Σx)²) / (n * (n - 1)). Both terms have the same scale:
    // twice the largest one.
    let (sum, _) = sum.total();
    let (squares, scale) = squares.total();
    let count = BigInt::from(numbers.len());
    let deviation = squares * &count - &sum * &sum;
    if deviation.is_zero() {
        return Some(Number::zero());
    }
    let divisor = &count * (&count - 1);
    let (variance, scale, rest) = quotient(deviation, scale, divisor, true);
    let root = variance.sqrt();
    let exact = rest.is_zero() && &root * &root == variance;
    let rest = if exact { 0 } else { 1 };
    Number::new(BigDecimal::new(root * 10 + rest, scale / 2 + 1))
}

/// The product, rounded to 34 digits at the end and to 100 on the way. Only
/// the result must be in range.
pub(crate) fn product(numbers: &[&Number]) -> Option<Number> {
    let mut product = BigDecimal::one();
    for number in numbers {
        if number.is_zero() {
            return Some(Number::zero());
        }
        product = round(product * &number.0, PRODUCT_PRECISION);
    }
    Number::new(product)
}

/// The leading digits of `digits / divisor` and their scale, which is even if
/// asked for. The last value is 0 if nothing was cut off, else ±1.
fn quotient(digits: BigInt, scale: i64, divisor: BigInt, even: bool) -> (BigInt, i64, BigInt) {
    let mut shift = QUOTIENT_DIGITS + length(&divisor) - length(&digits);
    if even {
        shift += (scale + shift).rem_euclid(2);
    }
    let (digits, divisor) = if shift >= 0 {
        (digits * ten_to(shift), divisor)
    } else {
        (digits, divisor * ten_to(-shift))
    };
    let quotient = &digits / &divisor;
    let rest = digits - &quotient * divisor;
    (quotient, scale + shift, rest.signum())
}

/// About the number of decimal digits.
fn length(value: &BigInt) -> i64 {
    // log10(2), rounded.
    i64::try_from(value.bits().saturating_mul(30_103) / 100_000).unwrap_or(i64::MAX)
}
