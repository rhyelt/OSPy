//! Gives the files the build puts on a disk the checksum the kernel writes after its own
//! (see `record` in runtime/filesys.c).

use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::io;
use std::os::unix::fs::FileExt;
use std::path::Path;

fn crc32(data: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (i, t) in table.iter_mut().enumerate() {
        *t = (0..8).fold(i as u32, |c, _| c >> 1 ^ (0xEDB8_8320 & (c & 1).wrapping_neg()));
    }
    !data.iter().fold(!0, |c, &b| c >> 8 ^ table[((c ^ b as u32) & 255) as usize])
}

/// The length and checksum of every file under a folder.
pub fn sums(folder: &Path, out: &mut HashSet<(u32, u32)>) -> io::Result<()> {
    for entry in fs::read_dir(folder)? {
        let path = entry?.path();
        if path.is_dir() {
            sums(&path, out)?;
        } else {
            out.insert(sum(&fs::read(path)?));
        }
    }
    Ok(())
}

fn sum(data: &[u8]) -> (u32, u32) {
    (data.len() as u32, crc32(data))
}

/// A FAT32 file system, `start` bytes into an image.
struct Volume {
    image: Vec<u8>,
    start: usize,
    dirty: BTreeSet<usize>,
    cluster: usize,
    table: usize,
    copies: usize,
    each: usize,
    data: usize,
}

impl Volume {
    fn get(&self, at: usize) -> u32 {
        u32::from_le_bytes(self.image[at..at + 4].try_into().unwrap())
    }
    fn put(&mut self, at: usize, bytes: &[u8]) {
        self.image[at..at + bytes.len()].copy_from_slice(bytes);
        self.dirty.extend(at / 512..=(at + bytes.len() - 1) / 512);
    }
    fn at(&self, cluster: u32) -> usize {
        self.data + (cluster as usize - 2) * self.cluster
    }
    /// How many clusters there are, counting only those the image holds.
    fn clusters(&self) -> u32 {
        ((self.image.len() - self.data) / self.cluster).min(self.each * 128 - 2) as u32
    }
    fn chain(&self, mut c: u32) -> Vec<u32> {
        let last = self.clusters() + 2;
        let mut out = Vec::new();
        while (2..last).contains(&c) && out.len() < last as usize {
            out.push(c);
            c = self.get(self.table + c as usize * 4) & 0x0FFF_FFFF;
        }
        out
    }
    fn link(&mut self, from: u32, to: u32) {
        for copy in 0..self.copies {
            self.put(self.table + copy * self.each * 512 + from as usize * 4, &to.to_le_bytes());
        }
    }

    fn sign(&mut self, entry: [u8; 32], wanted: &HashSet<(u32, u32)>) {
        let low = |i: usize| u16::from_le_bytes([entry[i], entry[i + 1]]) as u32;
        let first = low(20) << 16 | low(26);
        let size = u32::from_le_bytes(entry[28..32].try_into().unwrap());
        let mut chain = self.chain(first);
        let length = size as usize;
        if length == 0 || length > chain.len() * self.cluster {
            return;
        }
        let mut data: Vec<u8> = chain.iter().flat_map(|&c| &self.image[self.at(c)..self.at(c) + self.cluster]).copied().take(length).collect();
        let (_, crc) = sum(&data);
        if !wanted.contains(&(size, crc)) {
            return;
        }
        data.clear();
        data.extend_from_slice(b"OSPY");
        for part in [crc, size, first] {
            data.extend_from_slice(&part.to_le_bytes());
        }
        data.extend_from_slice(&entry[22..26]);
        let record = [crc.to_le_bytes(), crc32(&data).to_le_bytes()].concat();
        if length + 8 > chain.len() * self.cluster {
            let Some(free) = (2..self.clusters() + 2).find(|&c| self.get(self.table + c as usize * 4) & 0x0FFF_FFFF == 0) else { return };
            self.link(*chain.last().unwrap(), free);
            self.link(free, 0x0FFF_FFFF);
            chain.push(free);
            // The volume's count of free clusters is now unknown.
            let info = self.start + u16::from_le_bytes([self.image[self.start + 48], self.image[self.start + 49]]) as usize * 512;
            if self.get(info) == 0x4161_5252 {
                self.put(info + 488, &[0xFF; 8]);
            }
        }
        for (i, byte) in record.into_iter().enumerate() {
            let at = length + i;
            self.put(self.at(chain[at / self.cluster]) + at % self.cluster, &[byte]);
        }
    }
}

/// Signs each file in the image whose contents are among `wanted`. The image must be the
/// build's own, made by mtools.
pub fn sign(path: &Path, start: usize, wanted: &HashSet<(u32, u32)>) -> io::Result<()> {
    let image = fs::read(path)?;
    if image.len() < start + 512 {
        return Ok(());
    }
    let b = &image[start..start + 512];
    let word = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]) as usize;
    let long = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
    // Only FAT32 with ordinary sectors, which is what the build makes.
    if word(11) != 512 || word(22) != 0 || b[13] == 0 {
        return Ok(());
    }
    let (cluster, table, copies, each) = (b[13] as usize * 512, start + word(14) * 512, b[16] as usize, long(36) as usize);
    if !(1..=2).contains(&copies) || each == 0 || table.saturating_add(copies.saturating_mul(each).saturating_mul(512)) >= image.len() {
        return Ok(());
    }
    let mut folders = vec![long(44)];
    // A damaged disk can hold a folder inside itself.
    let mut seen = HashSet::new();
    let mut volume = Volume { data: table + copies * each * 512, image, start, dirty: BTreeSet::new(), cluster, table, copies, each };
    while let Some(folder) = folders.pop() {
        if !seen.insert(folder) {
            continue;
        }
        'folder: for c in volume.chain(folder) {
            for i in 0..volume.cluster / 32 {
                let at = volume.at(c) + i * 32;
                let entry: [u8; 32] = volume.image[at..at + 32].try_into().unwrap();
                match (entry[0], entry[11]) {
                    (0, _) => break 'folder,
                    (0xE5 | b'.', _) => {}
                    (_, a) if a & 0x08 != 0 => {} // the label and long names
                    (_, a) if a & 0x10 != 0 => folders.push((entry[21] as u32) << 24 | (entry[20] as u32) << 16 | (entry[27] as u32) << 8 | entry[26] as u32),
                    _ => volume.sign(entry, wanted),
                }
            }
        }
    }
    let file = fs::File::options().write(true).open(path)?;
    for sector in &volume.dirty {
        file.write_all_at(&volume.image[sector * 512..(sector + 1) * 512], *sector as u64 * 512)?;
    }
    Ok(())
}
