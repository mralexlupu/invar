//! Exact decimal numbers.

use std::cmp::Ordering;

/// A whole number divided by a power of ten. It has no zeros at the end of its decimals, so equal numbers look the same.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub(crate) struct Decimal {
    digits: i128,
    decimals: u32,
}

impl Decimal {
    pub const MAX_DECIMALS: u32 = 28;

    /// `None` if it has too many decimals.
    pub fn new(mut digits: i128, mut decimals: u32) -> Option<Self> {
        if digits == 0 {
            return Some(Decimal::default());
        }
        if let Ok(mut small) = i64::try_from(digits) {
            // The same as below, but much faster, and true of most numbers.
            while decimals > 0 && small % 10 == 0 {
                small /= 10;
                decimals -= 1;
            }
            digits = small.into();
        }
        while decimals > 0 && digits % 10 == 0 {
            digits /= 10;
            decimals -= 1;
        }
        (decimals <= Self::MAX_DECIMALS).then_some(Decimal { digits, decimals })
    }

    pub fn whole(number: i128) -> Self {
        Decimal { digits: number, decimals: 0 }
    }

    /// Reads `12`, `12.5` or `-12.50`.
    pub fn parse(text: &str) -> Option<Self> {
        let (sign, number) = text.strip_prefix('-').map_or(("", text), |rest| ("-", rest));
        let (whole, part) = number.split_once('.').unwrap_or((number, "0"));
        let is_number = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
        if !is_number(whole) || !is_number(part) {
            return None;
        }
        let part = part.trim_end_matches('0');
        Self::new(format!("{sign}{whole}{part}").parse().ok()?, part.len().try_into().ok()?)
    }

    pub fn is_whole(self) -> bool {
        self.decimals == 0
    }

    pub fn negate(self) -> Option<Self> {
        Some(Decimal { digits: self.digits.checked_neg()?, ..self })
    }

    /// The exact sum, or `None` if it has too many digits. The same goes for the next two.
    pub fn add(self, other: Self) -> Option<Self> {
        if self.decimals == other.decimals {
            return Self::new(self.digits.checked_add(other.digits)?, self.decimals);
        }
        let decimals = self.decimals.max(other.decimals);
        let widen = |n: Self| n.digits.checked_mul(10i128.pow(decimals - n.decimals));
        Self::new(widen(self)?.checked_add(widen(other)?)?, decimals)
    }
    pub fn subtract(self, other: Self) -> Option<Self> {
        self.add(other.negate()?)
    }
    pub fn multiply(self, other: Self) -> Option<Self> {
        Self::new(self.digits.checked_mul(other.digits)?, self.decimals + other.decimals)
    }

    /// Divides by a number other than zero. Halves round away from zero. `None` if the result has too many digits.
    pub fn divide(self, by: Self, decimals: u32) -> Option<Self> {
        let (mut top, mut bottom) = (self.digits.unsigned_abs(), by.digits.unsigned_abs());
        // The result is top / bottom, times ten to this power.
        let shift = i64::from(by.decimals) + i64::from(decimals) - i64::from(self.decimals);
        if shift < 0 {
            match 10u128.checked_pow(shift.unsigned_abs() as u32).and_then(|n| bottom.checked_mul(n)) {
                Some(wider) => bottom = wider,
                // That is more than twice the largest top.
                None => return Some(Decimal::default()),
            }
        }
        let mut result = top / bottom;
        top %= bottom;
        for _ in 0..shift {
            top = top.checked_mul(10)?;
            result = result.checked_mul(10)?.checked_add(top / bottom)?;
            top %= bottom;
        }
        if top >= bottom - top {
            result = result.checked_add(1)?;
        }
        let result = i128::try_from(result).ok()?;
        Self::new(if (self.digits < 0) == (by.digits < 0) { result } else { -result }, decimals)
    }

    pub fn round(self, decimals: u32) -> Option<Self> {
        if self.decimals <= decimals { Some(self) } else { self.divide(Self::whole(1), decimals) }
    }

    /// Cuts off the decimals after this many.
    pub fn cut(self, decimals: u32) -> Self {
        let extra = self.decimals.saturating_sub(decimals);
        Self::new(self.digits / 10i128.pow(extra), self.decimals - extra).unwrap_or_default()
    }

    /// Rounds, and writes exactly this many decimals.
    pub fn to_text(self, decimals: u32) -> Option<String> {
        let rounded = self.round(decimals)?;
        let mut text = rounded.to_string();
        if rounded.is_whole() && decimals > 0 {
            text.push('.');
        }
        text.extend((rounded.decimals..decimals).map(|_| '0'));
        Some(text)
    }
}

impl std::fmt::Display for Decimal {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let sign = if self.digits < 0 { "-" } else { "" };
        let decimals = self.decimals as usize;
        // At least one digit comes before the point.
        let digits = format!("{:0>1$}", self.digits.unsigned_abs(), decimals + 1);
        let (whole, part) = digits.split_at(digits.len() - decimals);
        if part.is_empty() { write!(f, "{sign}{whole}") } else { write!(f, "{sign}{whole}.{part}") }
    }
}

impl Ord for Decimal {
    fn cmp(&self, other: &Self) -> Ordering {
        if self.decimals == other.decimals {
            return self.digits.cmp(&other.digits);
        }
        let decimals = self.decimals.max(other.decimals);
        let widen = |n: &Self| n.digits.checked_mul(10i128.pow(decimals - n.decimals));
        if let (Some(a), Some(b)) = (widen(self), widen(other)) {
            return a.cmp(&b);
        }
        // The whole part rounded down, and the rest with the most decimals. Neither can overflow.
        let split = |n: &Self| {
            let one = 10i128.pow(n.decimals);
            (n.digits.div_euclid(one), n.digits.rem_euclid(one) * 10i128.pow(Self::MAX_DECIMALS - n.decimals))
        };
        split(self).cmp(&split(other))
    }
}
impl PartialOrd for Decimal {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(text: &str) -> Decimal {
        Decimal::parse(text).unwrap_or_else(|| panic!("{text}"))
    }

    #[test]
    fn text_comes_back() {
        for (text, shown) in [("0", "0"), ("-0.00", "0"), ("12.50", "12.5"), ("-0.05", "-0.05"), ("007", "7"), ("100", "100"), ("0.0000000000000000000000000001", "0.0000000000000000000000000001")] {
            assert_eq!(d(text).to_string(), shown);
        }
        for text in ["", "-", ".5", "5.", "1e5", "+1", "1,5", "0.00000000000000000000000000001", &"9".repeat(40)] {
            assert_eq!(Decimal::parse(text), None, "{text}");
        }
    }

    #[test]
    fn calculations_are_exact_or_fail() {
        assert_eq!(d("0.1").add(d("0.2")), Some(d("0.3")));
        assert_eq!(d("1").subtract(d("0.999")), Some(d("0.001")));
        assert_eq!(d("-1.25").multiply(d("0.8")), Some(d("-1")));
        assert_eq!(d("0.000000000000001").multiply(d("0.000000000000001")), None);
        assert_eq!(Decimal::whole(i128::MAX).add(d("1")), None);
        assert_eq!(Decimal::whole(i128::MIN).negate(), None);
    }

    #[test]
    fn division_rounds_halves_away_from_zero() {
        for (a, b, decimals, result) in [
            ("10", "3", 2, "3.33"), ("-20", "3", 2, "-6.67"), ("1", "8", 2, "0.13"), ("-1", "8", 2, "-0.13"), ("1", "-8", 3, "-0.125"),
            ("0.004", "1", 2, "0"), ("7", "0.5", 0, "14"), ("1", "3", 28, "0.3333333333333333333333333333"),
            ("0.0000000000000000000000000001", "99999999999999999999", 0, "0"),
        ] {
            assert_eq!(d(a).divide(d(b), decimals), Some(d(result)), "{a} / {b}");
        }
        assert_eq!(Decimal::whole(i128::MAX).divide(d("0.1"), 0), None);
        assert_eq!(d("2.345").round(2), Some(d("2.35")));
        assert_eq!(Decimal::whole(i128::MAX).round(28), Some(Decimal::whole(i128::MAX)));
        assert_eq!((d("-2.99").cut(0), d("2.99").cut(1), d("2").cut(1)), (d("-2"), d("2.9"), d("2")));
    }

    #[test]
    fn fixed_decimals() {
        for (n, decimals, text) in [("12", 2, "12.00"), ("12.5", 2, "12.50"), ("0.005", 2, "0.01"), ("-0.001", 2, "0.00"), ("12.5", 0, "13"), ("9.99", 1, "10.0")] {
            assert_eq!(d(n).to_text(decimals).as_deref(), Some(text));
        }
    }

    #[test]
    fn order() {
        let sorted = ["-170000000000000000000000000000000000000", "-1.5", "-1.05", "-1", "0", "0.0000000000000000000000000001", "0.9", "1", "1.05", "1.5", "170000000000000000000000000000000000000"].map(d);
        for (i, a) in sorted.iter().enumerate() {
            for (j, b) in sorted.iter().enumerate() {
                assert_eq!(a.cmp(b), i.cmp(&j), "{a} {b}");
            }
        }
    }

    /// Numbers that fit in 64 bits take shorter ways, which have to give the same as the long ones.
    #[test]
    fn small_numbers_calculate_like_large_ones() {
        let mut random: u64 = 7;
        let mut next = |below: u64| {
            random = random.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (random >> 33) % below
        };
        for _ in 0..20_000 {
            let mut number = || (i128::from(next(100_000)) - 50_000, next(5) as u32);
            let ((a, i), (b, j)) = (number(), number());
            let (x, y) = (Decimal::new(a, i).unwrap(), Decimal::new(b, j).unwrap());
            // Both as whole numbers of ten-thousandths.
            let (a, b) = (a * 10i128.pow(4 - i), b * 10i128.pow(4 - j));
            assert_eq!(x.cmp(&y), a.cmp(&b), "{x} {y}");
            assert_eq!((x.add(y), x.subtract(y), x.multiply(y)), (Decimal::new(a + b, 4), Decimal::new(a - b, 4), Decimal::new(a * b, 8)), "{x} {y}");
            assert!(x.decimals == 0 || x.digits % 10 != 0);
        }
    }
}
