pub trait Num: Sized {
    type FromStrRadixErr;
    fn from_str_radix(text: &str, radix: u32) -> Result<Self, Self::FromStrRadixErr>;
}
pub trait Zero {
    fn is_zero(&self) -> bool;
}
