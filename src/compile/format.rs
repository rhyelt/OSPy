//! The format part of an f-string.


/// `[[fill]align][+][0][width][,][.places][f|d]`, the common part of Python's format specs.
pub(super) struct Spec {
    pub(super) fill: u8,
    /// `<`, `>`, `^`, `=` (padding after the sign) or 0 for the value's own side.
    pub(super) align: u8,
    pub(super) sign: bool,
    pub(super) width: u32,
    pub(super) comma: bool,
    pub(super) places: Option<u8>,
}

impl Spec {
    pub(super) fn parse(text: &str) -> Option<Spec> {
        let mut t = text.as_bytes();
        let mut spec = Spec { fill: b' ', align: 0, sign: false, width: 0, comma: false, places: None };
        let side = |c: &u8| b"<>^".contains(c);
        if t.len() > 1 && side(&t[1]) && t[0].is_ascii() {
            (spec.fill, spec.align) = (t[0], t[1]);
            t = &t[2..];
        } else if t.first().map_or(false, side) {
            spec.align = t[0];
            t = &t[1..];
        }
        let take = |t: &mut &[u8], c: u8| t.first() == Some(&c) && { *t = &t[1..]; true };
        let digits = |t: &mut &[u8]| {
            let n = t.iter().take_while(|c| c.is_ascii_digit()).count();
            let value = std::str::from_utf8(&t[..n]).ok()?.parse::<u32>().ok();
            *t = &t[n..];
            value
        };
        spec.sign = take(&mut t, b'+');
        if take(&mut t, b'0') && spec.align == 0 {
            (spec.fill, spec.align) = (b'0', b'=');
        }
        spec.width = digits(&mut t).unwrap_or(0);
        spec.comma = take(&mut t, b',');
        if take(&mut t, b'.') {
            spec.places = Some(u8::try_from(digits(&mut t)?).ok().filter(|p| *p <= 15)?);
            if !take(&mut t, b'f') {
                return None;
            }
        } else {
            take(&mut t, b'd');
        }
        (t.is_empty() && spec.width <= 1000).then_some(spec)
    }
}
