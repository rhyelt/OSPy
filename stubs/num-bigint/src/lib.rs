//! An integer literal. One too large to hold stops at the largest value, which
//! the compiler then rejects like any other that does not fit in 64 bits.

use num_traits::{Num, Zero};

#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BigInt(i128);

#[derive(Debug)]
pub struct ParseBigIntError;

impl Num for BigInt {
    type FromStrRadixErr = ParseBigIntError;
    fn from_str_radix(text: &str, radix: u32) -> Result<Self, ParseBigIntError> {
        let mut value = None;
        for c in text.chars().filter(|c| *c != '_') {
            let digit = c.to_digit(radix).ok_or(ParseBigIntError)?;
            let so_far: i128 = value.unwrap_or(0);
            value = Some(so_far.saturating_mul(radix.into()).saturating_add(digit.into()));
        }
        value.map(BigInt).ok_or(ParseBigIntError)
    }
}
impl std::str::FromStr for BigInt {
    type Err = ParseBigIntError;
    fn from_str(text: &str) -> Result<Self, ParseBigIntError> {
        Self::from_str_radix(text, 10)
    }
}
impl Zero for BigInt {
    fn is_zero(&self) -> bool {
        self.0 == 0
    }
}
impl From<i32> for BigInt {
    fn from(value: i32) -> Self {
        BigInt(value.into())
    }
}
impl std::fmt::Display for BigInt {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        self.0.fmt(f)
    }
}
impl std::fmt::Debug for BigInt {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        self.0.fmt(f)
    }
}
