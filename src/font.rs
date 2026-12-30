//! The screen font for machines booted through UEFI, which have no text mode.
//! It is read from GRUB's own font file, so ospy does not carry one.

const FILES: [&str; 2] = ["/usr/share/grub/unicode.pf2", "/usr/share/grub2/unicode.pf2"];

/// Sixteen rows of eight pixels for each of the characters 32 to 126.
pub fn load() -> Option<[[u8; 16]; 95]> {
    FILES.iter().find_map(|f| parse(&std::fs::read(f).ok()?))
}

fn parse(data: &[u8]) -> Option<[[u8; 16]; 95]> {
    let be16 = |at: usize| Some(u16::from_be_bytes(data.get(at..at + 2)?.try_into().ok()?));
    let be32 = |at: usize| Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?) as usize);
    let (mut at, mut ascent, mut index) = (0, 0i32, None);
    while at + 8 <= data.len() {
        let (name, length) = (&data[at..at + 4], be32(at + 4)?);
        match name {
            b"ASCE" => ascent = be16(at + 8)? as i32,
            b"CHIX" => index = data.get(at + 8..(at + 8).checked_add(length)?),
            b"DATA" => break,
            _ => {}
        }
        at = at.checked_add(8 + length)?;
    }
    let mut font = [[0u8; 16]; 95];
    let mut found = 0;
    // Each entry: the character, a flag byte, and where its picture is.
    for entry in index?.chunks_exact(9) {
        let code = u32::from_be_bytes(entry[..4].try_into().ok()?);
        if !(32..127).contains(&code) {
            continue;
        }
        let glyph = u32::from_be_bytes(entry[5..].try_into().ok()?) as usize;
        let (width, height) = (be16(glyph)? as i32, be16(glyph + 2)? as i32);
        let (left, bottom) = (be16(glyph + 4)? as i16 as i32, be16(glyph + 6)? as i16 as i32);
        // Pixels are packed one after another, with no gap between rows.
        for y in 0..height {
            for x in 0..width {
                let bit = (y * width + x) as usize;
                let set = data.get(glyph + 10 + bit / 8)? & (0x80 >> (bit % 8)) != 0;
                let (row, column) = (ascent - bottom - height + y, left + x);
                if set && (0..16).contains(&row) && (0..8).contains(&column) {
                    font[(code - 32) as usize][row as usize] |= 0x80 >> column;
                }
            }
        }
        found += 1;
    }
    (found == 95).then_some(font)
}
