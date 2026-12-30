//! The little of the ELF format the build needs: the kernel's symbols, and
//! dropping the tables that only those needed.

fn num(data: &[u8], at: usize, size: usize) -> Option<u64> {
    let mut bytes = [0; 8];
    bytes[..size].copy_from_slice(data.get(at..at + size)?);
    Some(u64::from_le_bytes(bytes))
}

/// Every global symbol defined in the file, with its address.
pub fn symbols(elf: &[u8]) -> Option<Vec<(String, u64)>> {
    let wide = *elf.get(4)? == 2;
    let word = if wide { 8 } else { 4 };
    let (table, size, count) = if wide {
        (num(elf, 0x28, 8)?, num(elf, 0x3A, 2)?, num(elf, 0x3C, 2)?)
    } else {
        (num(elf, 0x20, 4)?, num(elf, 0x2E, 2)?, num(elf, 0x30, 2)?)
    };
    // Where a section's data is: (offset, size, link).
    let section = |i: u64| -> Option<(usize, usize, u64)> {
        let at = (table + i * size) as usize;
        let (offset, length, link) = if wide { (0x18, 0x20, 0x28) } else { (0x10, 0x14, 0x18) };
        Some((num(elf, at + offset, word)? as usize, num(elf, at + length, word)? as usize, num(elf, at + link, 4)?))
    };
    const SYMTAB: u64 = 2;
    let index = (0..count).find(|i| num(elf, (table + i * size) as usize + 4, 4) == Some(SYMTAB))?;
    let (start, length, names) = section(index)?;
    let names = section(names)?.0;

    let entry = if wide { 24 } else { 16 };
    let mut found = Vec::new();
    for at in (start..start + length).step_by(entry) {
        let (value, info, shndx) = if wide {
            (num(elf, at + 8, 8)?, *elf.get(at + 4)?, num(elf, at + 6, 2)?)
        } else {
            (num(elf, at + 4, 4)?, *elf.get(at + 12)?, num(elf, at + 14, 2)?)
        };
        // Global or weak, and defined here.
        if info >> 4 == 0 || shndx == 0 {
            continue;
        }
        let name = elf.get(names + num(elf, at, 4)? as usize..)?;
        let end = name.iter().position(|&b| b == 0)?;
        found.push((String::from_utf8_lossy(&name[..end]).into_owned(), value));
    }
    Some(found)
}

/// Cuts off the sections and symbols after the last loaded part: nothing needs them.
pub fn strip(elf: &mut Vec<u8>) -> Option<()> {
    let wide = *elf.get(4)? == 2;
    let (headers, size, count) = if wide {
        (num(elf, 0x20, 8)?, num(elf, 0x36, 2)?, num(elf, 0x38, 2)?)
    } else {
        (num(elf, 0x1C, 4)?, num(elf, 0x2A, 2)?, num(elf, 0x2C, 2)?)
    };
    let mut end = headers + size * count;
    for i in 0..count {
        let at = (headers + i * size) as usize;
        let (offset, length, word) = if wide { (8, 32, 8) } else { (4, 16, 4) };
        const LOAD: u64 = 1;
        let length = num(elf, at + length, word)?;
        if num(elf, at, 4)? == LOAD && length > 0 {
            end = end.max(num(elf, at + offset, word)? + length);
        }
    }
    // GRUB insists on a section table, so one empty entry takes the place of them all.
    let table = (end + 7) & !7;
    elf.truncate(end as usize);
    elf.resize(table as usize + if wide { 64 } else { 40 }, 0);
    let fields: [(usize, usize, u64); 3] =
        if wide { [(0x28, 8, table), (0x3C, 2, 1), (0x3E, 2, 0)] } else { [(0x20, 4, table), (0x30, 2, 1), (0x32, 2, 0)] };
    for (at, length, value) in fields {
        elf.get_mut(at..at + length)?.copy_from_slice(&value.to_le_bytes()[..length]);
    }
    Some(())
}
