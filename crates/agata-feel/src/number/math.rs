//! Square roots, logarithms, exponentials, remainders and rounding to a scale.
//! The work of each is bounded for every number, and only integers are used,
//! so results do not depend on the platform.

use std::sync::LazyLock;

use bigdecimal::num_bigint::{BigInt, Sign};
use bigdecimal::{BigDecimal, RoundingMode, Signed, Zero};

use super::{Number, exponent, round};

/// Decimal places of the fixed-point integers. A logarithm can be as close to
/// 0 as 1e-34, and next to a tie its third power, near 1e-100, decides.
const PLACES: i64 = 120;
/// Digits of a power before it is rounded to 34: an exact power with a tie in
/// the 35th digit is seen as one, and what only lies next to a tie is not.
const EXACT_PRECISION: u64 = 75;
/// `exp` halves its argument this often and squares the result as often.
const HALVINGS: usize = 8;

static ONE: LazyLock<BigInt> = LazyLock::new(|| ten_to(PLACES));
static LN_2: LazyLock<BigInt> = LazyLock::new(|| twice_atanh(&(&*ONE / 3)));
static LN_10: LazyLock<BigInt> = LazyLock::new(|| &*LN_2 * 3 + twice_atanh(&(&*ONE / 9)));

impl Number {
    /// `None` for a negative number.
    pub(crate) fn sqrt(&self) -> Option<Self> {
        if self.is_negative() {
            return None;
        }
        if self.is_zero() {
            return Some(Self::zero());
        }
        let (digits, scale) = self.0.as_bigint_and_exponent();
        // Enough digits for the root, and an even scale.
        let mut shift = 2 * PLACES - i64::try_from(self.0.digits()).ok()?;
        shift += (scale + shift).rem_euclid(2);
        let radicand = digits * ten_to(shift);
        let mut root = radicand.sqrt();
        let mut root_scale = (scale + shift) / 2;
        if &root * &root != radicand {
            // The root is irrational or longer: a last digit keeps it off a
            // tie.
            root = root * 10 + 1;
            root_scale += 1;
        }
        Self::new(BigDecimal::new(root, root_scale))
    }

    /// The natural logarithm. `None` for a number that is not positive.
    pub(crate) fn ln(&self) -> Option<Self> {
        if self.is_negative() || self.is_zero() {
            return None;
        }
        Self::new(BigDecimal::new(ln_fixed(&self.0), PLACES))
    }

    /// e to the power of `self`. `None` if that is too large.
    pub(crate) fn exp(&self) -> Option<Self> {
        Self::new(exp_of(&self.0)?)
    }

    /// `self` to a power that is no integer in the range of `i64`.
    pub(super) fn pow_real(&self, power: &Self) -> Option<Self> {
        if self.is_zero() {
            return (!power.is_negative()).then(Self::zero);
        }
        if self.is_negative() {
            return None;
        }
        let ln = BigDecimal::new(ln_fixed(&self.0), PLACES);
        if ln.is_zero() || power.is_zero() {
            return Some(Self::from(1));
        }
        // The exponents first: the product must not have thousands of digits.
        match exponent(&power.0) + exponent(&ln) {
            6.. if power.is_negative() == ln.is_negative() => None,
            6.. => Some(Self::zero()),
            ..-50 => Some(Self::from(1)),
            _ => Self::new(round(exp_of(&(&power.0 * ln))?, EXACT_PRECISION)),
        }
    }

    /// The remainder of the division rounded down: it has the sign of the
    /// divisor. `None` for a divisor of 0.
    pub(crate) fn modulo(&self, divisor: &Self) -> Option<Self> {
        if divisor.is_zero() {
            return None;
        }
        let remainder = if self.0.abs() < divisor.0.abs() {
            self.clone()
        } else {
            let (a, a_scale) = self.0.as_bigint_and_exponent();
            let (b, b_scale) = divisor.0.as_bigint_and_exponent();
            let scale = a_scale.max(b_scale);
            if a_scale <= b_scale {
                // The dividend may stand for thousands of digits: only the
                // remainder of the power of ten is computed.
                let modulus = b.abs();
                let power = BigInt::from(10).modpow(&BigInt::from(b_scale - a_scale), &modulus);
                Self::new(BigDecimal::new((a * power) % modulus, scale))?
            } else {
                // Not smaller than the divisor, so the two scales are at
                // most 34 apart.
                Self::new(BigDecimal::new(a % (b * ten_to(a_scale - b_scale)), scale))?
            }
        };
        if remainder.is_zero() || remainder.is_negative() == divisor.is_negative() {
            Some(remainder)
        } else {
            remainder.checked_add(divisor)
        }
    }

    /// Rounded to `scale` digits after the point; before it, if negative.
    /// `None` if the result is too large.
    pub(crate) fn round_to(&self, scale: i64, mode: RoundingMode) -> Option<Self> {
        // 0 has no side to round to.
        if self.is_zero() || self.0.fractional_digit_count() <= scale {
            return Some(self.clone());
        }
        // A value far below the last kept digit only matters for its sign.
        if exponent(&self.0) < -scale - 1 {
            let sign = if self.is_negative() { -1 } else { 1 };
            let small = BigDecimal::new(BigInt::from(sign), scale + 2);
            return Self::new(small.with_scale_round(scale, mode));
        }
        Self::new(self.0.with_scale_round(scale, mode))
    }

    pub(crate) fn is_negative(&self) -> bool {
        self.0.sign() == Sign::Minus
    }
}

/// For a power that is positive and below about 25,000.
pub(super) fn ten_to(power: i64) -> BigInt {
    BigInt::from(10).pow(u32::try_from(power).unwrap_or_default())
}

/// `2 * atanh(y)`, which is `ln((1 + y) / (1 - y))`, for a small `y`.
fn twice_atanh(y: &BigInt) -> BigInt {
    let square = y * y / &*ONE;
    let (mut power, mut sum) = (y.clone(), y.clone());
    let mut divisor = 1;
    while !power.is_zero() {
        power = power * &square / &*ONE;
        divisor += 2;
        sum += &power / divisor;
    }
    sum * 2
}

/// The natural logarithm of a positive number of at most 34 digits.
fn ln_fixed(value: &BigDecimal) -> BigInt {
    let (digits, _) = value.as_bigint_and_exponent();
    // value = m * 10^exponent with 1 <= m < 10.
    let places = i64::try_from(value.digits()).unwrap_or(PLACES) - 1;
    let mut m = digits * ten_to(PLACES - places);
    let limit = &*ONE * 3 / 2;
    let mut halved = 0;
    while m >= limit {
        m /= 2;
        halved += 1;
    }
    let y = (&m - &*ONE) * &*ONE / (&m + &*ONE);
    &*LN_10 * exponent(value) + &*LN_2 * halved + twice_atanh(&y)
}

/// e to the power of `x`, to nearly `PLACES` digits. 0 if far below the range
/// of the numbers, `None` if far above.
fn exp_of(x: &BigDecimal) -> Option<BigDecimal> {
    let negative = x.sign() == Sign::Minus;
    match exponent(x) {
        // Far beyond the range of the numbers.
        7.. if !x.is_zero() => return negative.then(BigDecimal::zero),
        // Rounds to 1, as does 0.
        ..-50 => return Some(BigDecimal::from(1)),
        _ => {}
    }
    let x = x
        .with_scale_round(PLACES, RoundingMode::Down)
        .into_bigint_and_exponent()
        .0;
    // e^x = 10^tens * e^rest
    let tens: BigInt = &x / &*LN_10;
    let rest = (x - &tens * &*LN_10) >> HALVINGS;
    let (mut term, mut sum) = (ONE.clone(), ONE.clone());
    let mut i = 0;
    while !term.is_zero() {
        i += 1;
        term = term * &rest / &*ONE / i;
        sum += &term;
    }
    for _ in 0..HALVINGS {
        sum = &sum * &sum / &*ONE;
    }
    let scale = PLACES - i64::try_from(tens).ok()?;
    Some(BigDecimal::new(sum, scale))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants() {
        let digits = |n: &BigInt| n.to_string()[..60].to_owned();
        assert_eq!(
            digits(&LN_2),
            "693147180559945309417232121458176568075500134360255254120680"
        );
        assert_eq!(
            digits(&LN_10),
            "230258509299404568401799145468436420760110148862877297603332"
        );
    }
}
