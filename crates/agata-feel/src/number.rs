//! FEEL numbers: 34-digit decimals (ADR-0034).

use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::num::NonZeroU64;
use std::str::FromStr;

use bigdecimal::num_bigint::{BigInt, BigUint, Sign};
use bigdecimal::{BigDecimal, One, RoundingMode, Zero};

mod math;
pub(crate) mod sum;

const PRECISION: u64 = 34;
/// Precision of intermediate results in [`Number::pow`].
const WORKING_PRECISION: u64 = 60;
const MAX_EXPONENT: i64 = 6144;
const MIN_EXPONENT: i64 = -6143;

/// A decimal number with 34 significant digits, rounded half-even, like IEEE
/// 754 decimal128. There is no NaN and no infinity: operations whose result
/// does not exist return `None`.
// Invariant: at most 34 digits, no trailing zeros, exponent in range.
#[derive(Clone)]
pub struct Number(BigDecimal);

impl Number {
    /// Rounds and checks the range. Underflow gives 0, overflow `None`.
    fn new(value: BigDecimal) -> Option<Self> {
        let value = round(value, PRECISION);
        if value.is_zero() {
            return Some(Self::zero());
        }
        let value = value.normalized();
        match exponent(&value) {
            e if e > MAX_EXPONENT => None,
            e if e < MIN_EXPONENT => Some(Self::zero()),
            _ => Some(Self(value)),
        }
    }

    /// Like [`str::parse`], but fails instead of rounding to 34 digits or
    /// becoming 0.
    pub fn parse_exact(text: &str) -> Result<Self, ParseNumberError> {
        let number: Self = text.parse()?;
        let mantissa = text.split(['e', 'E']).next().unwrap_or_default();
        // The digits without leading zeros, and the length up to the last
        // one that is not zero.
        let digits = mantissa
            .bytes()
            .filter(u8::is_ascii_digit)
            .skip_while(|digit| *digit == b'0');
        let significant = digits
            .enumerate()
            .filter(|(_, digit)| *digit != b'0')
            .last()
            .map_or(0, |(last, _)| last + 1);
        let rounded = significant as u64 > PRECISION;
        let underflow = number.is_zero() && significant > 0;
        if rounded || underflow {
            return Err(ParseNumberError);
        }
        Ok(number)
    }

    pub fn zero() -> Self {
        Self(BigDecimal::zero())
    }

    pub fn is_zero(&self) -> bool {
        self.0.is_zero()
    }

    /// Whether the number has no fraction.
    pub(crate) fn is_integer(&self) -> bool {
        // Without trailing zeros, a fraction shows in the scale.
        self.is_zero() || self.0.fractional_digit_count() <= 0
    }

    pub fn checked_add(&self, other: &Self) -> Option<Self> {
        if self.is_zero() {
            return Some(other.clone());
        }
        if other.is_zero() {
            return Some(self.clone());
        }
        // Far apart, the smaller operand cannot change the rounded result.
        // Adding them exactly would create thousands of digits.
        let gap = exponent(&self.0) - exponent(&other.0);
        if gap.unsigned_abs() > 2 * PRECISION + 2 {
            return Some(if gap > 0 { self } else { other }.clone());
        }
        Self::new(&self.0 + &other.0)
    }

    pub fn checked_sub(&self, other: &Self) -> Option<Self> {
        self.checked_add(&-other)
    }

    pub fn checked_mul(&self, other: &Self) -> Option<Self> {
        Self::new(&self.0 * &other.0)
    }

    /// `None` for a division by zero.
    pub fn checked_div(&self, other: &Self) -> Option<Self> {
        if other.is_zero() {
            return None;
        }
        Self::new(sum::divided(&self.0, &other.0))
    }

    /// `self` to the power of `exp`. `None` if the result does not exist: it
    /// is too large, a negative number has no fractional power, and 0 no
    /// negative one.
    pub fn checked_pow(&self, exp: &Self) -> Option<Self> {
        let Some(n) = exp.to_i64() else {
            return self.pow_real(exp);
        };
        if self.is_zero() {
            return match n.cmp(&0) {
                Ordering::Less => None,
                Ordering::Equal => Some(Self(BigDecimal::one())),
                Ordering::Greater => Some(Self::zero()),
            };
        }
        let mut result = BigDecimal::one();
        let mut base = self.0.clone();
        let mut left = n.unsigned_abs();
        while left > 0 {
            if left & 1 == 1 {
                result = round(result * &base, WORKING_PRECISION);
            }
            left >>= 1;
            if left > 0 {
                base = round(base.square(), WORKING_PRECISION);
                // The result only moves further away from 1, so stop before
                // the exponent itself overflows.
                let e = exponent(&base);
                if e.abs() > 2 * MAX_EXPONENT {
                    return if (e > 0) == (n > 0) {
                        None
                    } else {
                        Some(Self::zero())
                    };
                }
            }
        }
        if n < 0 {
            result = sum::divided(&BigDecimal::one(), &result);
        }
        Self::new(result)
    }

    /// Rounded to 34 digits, like every number.
    pub(crate) fn from_i128(value: i128) -> Option<Self> {
        Self::new(BigDecimal::from(value))
    }

    /// `factor` times `self` without its fraction, computed exactly. `None` if
    /// that is out of range.
    pub(crate) fn mul_trunc(&self, factor: i128) -> Option<i128> {
        // At most 34 digits times 39 digits.
        trunc(&(&self.0 * BigDecimal::from(factor)))
    }

    /// `dividend` divided by `self` without the fraction, computed exactly.
    /// `None` for a division by zero and if the result is out of range.
    pub(crate) fn div_into_trunc(&self, dividend: i128) -> Option<i128> {
        if self.is_zero() {
            return None;
        }
        if dividend == 0 {
            return Some(0);
        }
        // The exponents first: the powers of ten below must stay small.
        let gap = exponent(&BigDecimal::from(dividend)) - exponent(&self.0);
        match gap {
            ..-1 => return Some(0),
            40.. => return None,
            _ => {}
        }
        let (digits, scale) = self.0.as_bigint_and_exponent();
        let power = BigInt::from(10).pow(u32::try_from(scale.unsigned_abs()).ok()?);
        let dividend = BigInt::from(dividend);
        let quotient = if scale < 0 {
            dividend / (digits * power)
        } else {
            dividend * power / digits
        };
        i128::try_from(quotient).ok()
    }

    /// The value without its fraction, if that is in range.
    pub(crate) fn trunc_to_i128(&self) -> Option<i128> {
        trunc(&self.0)
    }

    /// The value as `i64`, if it is an integer in range.
    pub fn to_i64(&self) -> Option<i64> {
        if exponent(&self.0) > 18 {
            return None;
        }
        let (digits, scale) = self.0.as_bigint_and_exponent();
        if scale > 0 {
            return None;
        }
        let factor = 10_i64.checked_pow(u32::try_from(-scale).ok()?)?;
        i64::try_from(digits).ok()?.checked_mul(factor)
    }
}

fn round(value: BigDecimal, precision: u64) -> BigDecimal {
    match NonZeroU64::new(precision) {
        Some(p) if value.digits() > precision => {
            value.with_precision_round(p, RoundingMode::HalfEven)
        }
        _ => value,
    }
}

fn trunc(value: &BigDecimal) -> Option<i128> {
    // The scale of a zero says nothing about its size.
    if value.is_zero() {
        return Some(0);
    }
    // The exponent first: a huge or tiny number must not be written out.
    match exponent(value) {
        ..0 => Some(0),
        0..=38 => {
            let whole = value.with_scale_round(0, RoundingMode::Down);
            i128::try_from(whole.as_bigint_and_exponent().0).ok()
        }
        _ => None,
    }
}

/// The exponent in scientific notation: 3 for 1234.
fn exponent(value: &BigDecimal) -> i64 {
    let digits = i64::try_from(value.digits()).unwrap_or(i64::MAX);
    (digits - 1).saturating_sub(value.fractional_digit_count())
}

impl std::ops::Neg for &Number {
    type Output = Number;
    fn neg(self) -> Number {
        Number(-&self.0)
    }
}

impl From<i64> for Number {
    fn from(value: i64) -> Self {
        // At most 19 digits: always exact and in range.
        Self(BigDecimal::from(value).normalized())
    }
}

/// The text is not a number, or it is too large.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not a number in the supported range")]
pub struct ParseNumberError;

impl FromStr for Number {
    type Err = ParseNumberError;

    /// Reads `[-+]digits[.digits][e[-+]digits]`, also with no digits before
    /// the point. The exponent is checked before any memory is reserved.
    fn from_str(text: &str) -> Result<Self, ParseNumberError> {
        let err = ParseNumberError;
        let (negative, unsigned) = match text.as_bytes().first() {
            Some(b'-') => (true, &text[1..]),
            Some(b'+') => (false, &text[1..]),
            _ => (false, text),
        };
        let (mantissa, exp) = match unsigned.find(['e', 'E']) {
            Some(i) => (&unsigned[..i], Some(&unsigned[i + 1..])),
            None => (unsigned, None),
        };
        let (int, frac) = mantissa.split_once('.').unwrap_or((mantissa, ""));
        let all_digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
        if !all_digits(int) || !all_digits(frac) || (int.is_empty() && frac.is_empty()) {
            return Err(err);
        }
        let exp = match exp {
            None => 0,
            Some(e) => {
                let digits = e.strip_prefix(['-', '+']).unwrap_or(e);
                if digits.is_empty() || !all_digits(digits) {
                    return Err(err);
                }
                // Out of i64 range: far beyond every limit in either direction.
                e.parse::<i64>().unwrap_or(if e.starts_with('-') {
                    i64::MIN / 4
                } else {
                    i64::MAX / 4
                })
            }
        };
        // The digits from the first to the last one that is not zero. Only
        // these are copied.
        let zeros = |b: &u8| *b == b'0';
        let digits = || int.bytes().chain(frac.bytes());
        let len = int.len() + frac.len();
        let leading = digits().take_while(zeros).count();
        if leading == len {
            return Ok(Self::zero());
        }
        let trailing = frac
            .bytes()
            .rev()
            .chain(int.bytes().rev())
            .take_while(zeros)
            .count();
        let significant = len - leading - trailing;
        // Two digits more than the result keeps. A 1 in the last place stands
        // for all that are cut off, so rounding goes the same way.
        let kept = significant.min(PRECISION as usize + 2);
        let mut head: Vec<u8> = digits().skip(leading).take(kept).collect();
        if kept < significant {
            head[kept - 1] = b'1';
        }
        let signed = |n: usize| i64::try_from(n).map_err(|_| err);
        let scale = signed(frac.len())?
            .saturating_sub(signed(trailing + significant - kept)?)
            .saturating_sub(exp);
        let adjusted = (signed(kept)? - 1).saturating_sub(scale);
        if adjusted > MAX_EXPONENT {
            return Err(err);
        }
        if adjusted < MIN_EXPONENT - 1 {
            return Ok(Self::zero());
        }
        let sign = if negative { Sign::Minus } else { Sign::Plus };
        let magnitude = BigUint::parse_bytes(&head, 10).ok_or(err)?;
        Self::new(BigDecimal::new(
            BigInt::from_biguint(sign, magnitude),
            scale,
        ))
        .ok_or(err)
    }
}

impl fmt::Display for Number {
    /// Plain notation, never with an exponent.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0.to_plain_string())
    }
}

impl fmt::Debug for Number {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Number({})", self.0.to_scientific_notation())
    }
}

impl PartialEq for Number {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Number {}

impl Hash for Number {
    fn hash<H: Hasher>(&self, state: &mut H) {
        // Without trailing zeros the representation is unique.
        self.0.as_bigint_and_exponent().hash(state);
    }
}

impl PartialOrd for Number {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Number {
    fn cmp(&self, other: &Self) -> Ordering {
        let (a, b) = (&self.0, &other.0);
        let sign = |v: &BigDecimal| match v.sign() {
            Sign::Minus => -1,
            Sign::NoSign => 0,
            Sign::Plus => 1,
        };
        let by_sign = sign(a).cmp(&sign(b));
        if by_sign != Ordering::Equal || a.is_zero() {
            return by_sign;
        }
        // Different magnitudes are decided without aligning the digits.
        match exponent(a).cmp(&exponent(b)) {
            Ordering::Equal => a.cmp(b),
            o if sign(a) < 0 => o.reverse(),
            o => o,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(text: &str) -> Number {
        text.parse().unwrap()
    }

    /// ADR-0034 point 2.
    #[test]
    fn results_have_34_digits_rounded_half_even() {
        let div = |a, b| n(a).checked_div(&n(b)).unwrap().to_string();
        assert_eq!(div("1", "3"), format!("0.{}", "3".repeat(34)));
        assert_eq!(div("2", "3"), format!("0.{}7", "6".repeat(33)));
        // 35 digits ending in a tie: to the even neighbor.
        let head = "123456789012345678901234567890123";
        assert_eq!(n(&format!("{head}45")).to_string(), format!("{head}40"));
        assert_eq!(n(&format!("{head}55")).to_string(), format!("{head}60"));
        assert_eq!(n(&format!("{head}4501")).to_string(), format!("{head}5000"));
    }

    /// Compared with the quotient that `bigdecimal` computes to 100 digits.
    #[test]
    fn quotients_are_rounded_once() {
        let texts = [
            "0",
            "1",
            "-3",
            "7",
            "8",
            "0.3",
            "1e6144",
            "-1e-6143",
            "1.000000000000000000000000000000001",
            "-9.999999999999999999999999999999999",
            "1234567890123456789012345678901234",
            "9.876543210987654321098765432109877e6143",
            "9.876543210987654321098765432109877e-6110",
            "1.234567890123456789012345678901235e-34",
        ];
        for a in texts {
            for b in texts {
                let (a, b) = (n(a), n(b));
                if b.is_zero() {
                    assert_eq!(a.checked_div(&b), None);
                    continue;
                }
                assert_eq!(a.checked_div(&b), Number::new(&a.0 / &b.0), "{a:?} / {b:?}");
            }
        }
        // A tie in the 35th digit goes to the even neighbor, whatever the signs.
        let tie = n("2469135780246913578024691357802469");
        for (a, b) in [("1", "2"), ("-1", "2"), ("1", "-2"), ("-1", "-2")] {
            let (a, b) = (tie.checked_mul(&n(a)).unwrap(), n(b));
            let half = Number::new(&a.0 / &b.0);
            assert_eq!(a.checked_div(&b), half);
        }
    }

    #[test]
    fn decimal_fractions_are_exact() {
        assert_eq!(n("0.1").checked_add(&n("0.2")).unwrap().to_string(), "0.3");
        assert_eq!(n("0"), n("0.00"));
        assert_eq!(n("-0"), n("0"));
        assert_eq!(n("12300"), n("1.23e4"));
        assert_eq!(n(".5").to_string(), "0.5");
    }

    /// ADR-0034 point 3: checked before memory is reserved.
    #[test]
    fn exponent_range() {
        for text in [
            "1e6145",
            "1e999999999",
            "1e99999999999999999999999",
            "-10e6144",
        ] {
            assert_eq!(text.parse::<Number>(), Err(ParseNumberError), "{text}");
        }
        for text in [
            "1e-6144",
            "1e-999999999",
            "1e-99999999999999999999999",
            "0e999999999",
        ] {
            assert_eq!(n(text), Number::zero(), "{text}");
        }
        let max = n("9.999999999999999999999999999999999e6144");
        assert_eq!(max.checked_add(&max), None);
        assert_eq!(max.checked_mul(&n("10")), None);
        assert_eq!(n("1e-6143").checked_div(&n("10")), Some(Number::zero()));
    }

    #[test]
    fn long_mantissas_are_rounded_like_short_ones() {
        let zeros = "0".repeat(100_000);
        let head = "1234567890123456789012345678901234";
        assert_eq!(n(&format!("{head}{zeros}e-100000")), n(head));
        assert_eq!(n(&format!("{head}5{zeros}e-100001")), n(head));
        let up = "1234567890123456789012345678901235";
        assert_eq!(n(&format!("{head}5{zeros}1e-100002")), n(up));
        assert_eq!(
            n(&format!("0.{zeros}{head}e100000")),
            n(&format!("0.{head}"))
        );
    }

    #[test]
    fn rejects_malformed_text() {
        for text in [
            "", "-", ".", "1e", "1e+", "e1", "1_0", "0x1", " 1", "1.2.3", "+-1", "1e--1",
        ] {
            assert!(text.parse::<Number>().is_err(), "{text:?}");
        }
    }

    #[test]
    fn far_apart_operands() {
        let (big, small) = (n("1e6144"), n("1e-6143"));
        assert_eq!(big.checked_add(&small), Some(big.clone()));
        assert_eq!(small.checked_sub(&big), Some(-&big));
        assert!(small < big && -&big < small && -&big < -&small);
    }

    #[test]
    fn powers() {
        let pow = |a, b| n(a).checked_pow(&n(b));
        assert_eq!(pow("2", "10"), Some(n("1024")));
        assert_eq!(pow("2", "-2"), Some(n("0.25")));
        assert_eq!(pow("-3", "3"), Some(n("-27")));
        assert_eq!(pow("-3", "-3"), n("-1").checked_div(&n("27")));
        assert_eq!(
            pow("1.234567890123456789012345678901234", "-3"),
            Some(n("0.5314410143489072597152206260044985"))
        );
        assert_eq!(pow("0", "0"), Some(n("1")));
        assert_eq!(pow("0", "-1"), None);
        assert_eq!(pow("4", "0.5"), Some(n("2")));
        assert_eq!(pow("-4", "0.5"), None);
        assert_eq!(pow("10", "999999999999"), None);
        assert_eq!(pow("10", "-999999999999"), Some(Number::zero()));
        assert_eq!(pow("0.1", "999999999999"), Some(Number::zero()));
        assert_eq!(pow("0.1", "-999999999999"), None);
        assert_eq!(pow("1", "999999999999"), Some(n("1")));
    }

    #[test]
    fn to_i64_only_for_integers_in_range() {
        for v in [0, 1, -1, 100, i64::MAX, i64::MIN] {
            assert_eq!(Number::from(v).to_i64(), Some(v));
        }
        for text in ["0.5", "9223372036854775808", "1e6144", "1e-6143"] {
            assert_eq!(n(text).to_i64(), None, "{text}");
        }
    }

    #[test]
    fn truncation_toward_zero() {
        for (text, expected) in [
            ("0", Some(0)),
            ("59.9999", Some(59)),
            ("-1.9", Some(-1)),
            ("1e30", Some(10_i128.pow(30))),
            ("1e-6000", Some(0)),
            ("-1e-6000", Some(0)),
            ("1e39", None),
            ("2e38", None),
            ("1e6000", None),
        ] {
            let number: Number = text.parse().unwrap();
            assert_eq!(number.trunc_to_i128(), expected, "{text}");
        }
    }
}
