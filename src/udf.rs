//! Reads UDF, the format of DVDs and of the discs that install Windows.

use crate::iso::{About, Contents, Extent, List, SECTOR, le16, le32, seconds, unreadable, utf16};
use crate::{Error, Result};

/// Tags of what lies on the disc.
const ANCHOR: u16 = 2;
const PARTITION: u16 = 5;
const VOLUME: u16 = 6;
const END: u16 = 8;
const FILE_SET: u16 = 256;
const NAME: u16 = 257;
const MORE_EXTENTS: u16 = 258;
const FILE_ENTRY: u16 = 261;
const EXTENDED_FILE_ENTRY: u16 = 266;

/// The kinds of file that matter.
const FOLDER: u8 = 4;
const FILE: u8 = 5;
const OLD_FILE: u8 = 0;
const LINK: u8 = 12;

const MOST_DESCRIPTORS: u64 = 64;
const LONGEST_LINK: u64 = 4096;

/// A place inside a partition.
#[derive(Clone, Copy)]
struct Spot {
    block: u32,
    partition: u16,
}

impl Spot {
    /// From an address with a length, a block and a partition.
    fn parse(data: &[u8]) -> Self {
        Self {
            block: le32(data, 4),
            partition: le16(data, 8),
        }
    }
}

enum Partition {
    /// Where it starts, in blocks.
    Plain(u64),
    /// It is a file in another one.
    Metadata(Vec<Extent>),
}

struct Disc {
    block: u64,
    partitions: Vec<Partition>,
}

/// What a file entry says.
struct Node {
    kind: u8,
    extents: Vec<Extent>,
    modified: Option<i64>,
    mode: u32,
}

/// Every structure starts with a tag that has a checksum of its own.
fn tag(data: &[u8]) -> Option<u16> {
    let head = data.get(..16)?;
    let sum = |i: usize| if i == 4 { 0 } else { head[i] };
    let sum = (0..16).fold(0u8, |all, i| all.wrapping_add(sum(i)));
    (sum == head[4]).then(|| le16(head, 0))
}

fn unsupported() -> Error {
    Error::Unsupported("it is a rare kind of disc".into())
}

pub(crate) fn list(list: &mut List) -> Result<()> {
    let (disc, set) = Disc::open(list)?;
    let set = disc.read(list, set)?;
    if tag(&set) != Some(FILE_SET) {
        return Err(unreadable());
    }
    let root = Spot::parse(&set[400..]);
    let node = disc.node(list, root)?;
    if node.kind != FOLDER {
        return Err(unreadable());
    }
    list.walk(node, |list, folder, path| {
        disc.read_folder(list, folder, path)
    })
}

impl Disc {
    /// Also returns where the description of the files is.
    fn open(list: &mut List) -> Result<(Self, Spot)> {
        let sectors = list.source.length() / SECTOR;
        let places = [256, sectors.saturating_sub(1), sectors.saturating_sub(257)];
        for sector in places.into_iter().filter(|&sector| sector < sectors) {
            let anchor = list.read(sector * SECTOR, SECTOR)?;
            if tag(&anchor) != Some(ANCHOR) {
                continue;
            }
            // The second copy is for when the first is damaged.
            for at in [16, 24] {
                let (length, start) = (le32(&anchor, at), le32(&anchor, at + 4));
                match Self::describe(list, start.into(), u64::from(length) / SECTOR) {
                    Err(Error::Damaged(_)) => {}
                    result => return result,
                }
            }
        }
        Err(unreadable())
    }

    fn describe(list: &mut List, start: u64, count: u64) -> Result<(Self, Spot)> {
        // Later versions of a descriptor have a higher number.
        let mut volume: Option<Vec<u8>> = None;
        let mut partitions: Vec<Vec<u8>> = Vec::new();
        for sector in start..start + count.min(MOST_DESCRIPTORS) {
            let data = list.read(sector * SECTOR, SECTOR)?;
            match tag(&data) {
                Some(VOLUME) => {
                    if volume
                        .as_ref()
                        .is_none_or(|v| le32(v, 16) <= le32(&data, 16))
                    {
                        volume = Some(data);
                    }
                }
                Some(PARTITION) => {
                    let is_same = |p: &Vec<u8>| le16(p, 22) == le16(&data, 22);
                    match partitions.iter_mut().find(|p| is_same(p)) {
                        Some(old) if le32(old, 16) <= le32(&data, 16) => *old = data,
                        Some(_) => {}
                        None => partitions.push(data),
                    }
                }
                Some(END) | None => break,
                Some(_) => {}
            }
        }
        let volume = volume.ok_or_else(unreadable)?;
        let block = u64::from(le32(&volume, 212));
        if !matches!(block, 512 | 1024 | 2048) {
            return Err(unsupported());
        }
        let start_of = |number: u16| {
            let found = partitions.iter().find(|p| le16(p, 22) == number);
            found
                .map(|p| u64::from(le32(p, 188)))
                .ok_or_else(unreadable)
        };
        let mut disc = Self {
            block,
            partitions: Vec::new(),
        };
        let mut maps = volume[440..]
            .get(..le32(&volume, 264) as usize)
            .ok_or_else(unreadable)?;
        while let [kind, length, ..] = *maps {
            let map = maps.get(..length.into()).ok_or_else(unreadable)?;
            maps = &maps[map.len()..];
            let partition = match (kind, map.len()) {
                (1, 6) => Partition::Plain(start_of(le16(map, 4))?),
                (2, 64) if map[5..].starts_with(b"*UDF Metadata Partition") => {
                    disc.metadata(list, map, start_of(le16(map, 38))?)?
                }
                // Discs that were written bit by bit, and those that replace bad blocks.
                (2, 64) => return Err(unsupported()),
                _ => return Err(unreadable()),
            };
            disc.partitions.push(partition);
        }
        Ok((disc, Spot::parse(&volume[248..])))
    }

    /// Newer discs keep their lists in a file, of which there are two copies.
    fn metadata(&self, list: &mut List, map: &[u8], start: u64) -> Result<Partition> {
        let inner = Self {
            block: self.block,
            partitions: vec![Partition::Plain(start)],
        };
        let mut read = |at| {
            let block = le32(map, at);
            inner.node(
                list,
                Spot {
                    block,
                    partition: 0,
                },
            )
        };
        let node = read(40).or_else(|_| read(44))?;
        Ok(Partition::Metadata(node.extents))
    }

    /// Where these bytes of a partition are on the disc.
    fn locate(
        &self,
        list: &mut List,
        spot: Spot,
        mut length: u64,
        extents: &mut Vec<Extent>,
    ) -> Result<()> {
        let mut from = u64::from(spot.block) * self.block;
        match self.partitions.get(usize::from(spot.partition)) {
            None => Err(unreadable()),
            Some(Partition::Plain(start)) => {
                let at = Some(start * self.block + from);
                extents.push(Extent { at, length });
                Ok(())
            }
            Some(Partition::Metadata(pieces)) => {
                for piece in pieces {
                    if length == 0 {
                        break;
                    }
                    list.spend(8)?;
                    if from >= piece.length {
                        from -= piece.length;
                        continue;
                    }
                    let n = length.min(piece.length - from);
                    let at = piece.at.map(|at| at + from);
                    extents.push(Extent { at, length: n });
                    length -= n;
                    from = 0;
                }
                match length {
                    0 => Ok(()),
                    _ => Err(unreadable()),
                }
            }
        }
    }

    /// Where a block is on the disc.
    fn place(&self, list: &mut List, spot: Spot) -> Result<u64> {
        let mut extents = Vec::new();
        self.locate(list, spot, self.block, &mut extents)?;
        match extents[..] {
            [Extent { at: Some(at), .. }] => Ok(at),
            _ => Err(unreadable()),
        }
    }

    fn read(&self, list: &mut List, spot: Spot) -> Result<Vec<u8>> {
        let at = self.place(list, spot)?;
        list.read(at, self.block)
    }

    fn node(&self, list: &mut List, spot: Spot) -> Result<Node> {
        let at = self.place(list, spot)?;
        let data = list.read(at, self.block)?;
        // Where the size, the date and the lengths of what follows are.
        let (size, date, lengths) = match tag(&data) {
            Some(FILE_ENTRY) => (56, 84, 168),
            Some(EXTENDED_FILE_ENTRY) => (56, 92, 208),
            _ => return Err(unreadable()),
        };
        // Any other one is for discs that can be written only once.
        if le16(&data, 20) != 4 {
            return Err(unsupported());
        }
        let size = u64::from_le_bytes(data[size..size + 8].try_into().expect("eight bytes"));
        let start = (lengths + 8usize).saturating_add(le32(&data, lengths) as usize);
        let end = start.saturating_add(le32(&data, lengths + 4) as usize);
        let addresses = data.get(start..end).ok_or_else(unreadable)?;

        let mut extents = Vec::new();
        let step = match le16(&data, 34) & 7 {
            0 => 8,
            1 => 16,
            // Small files are right here.
            3 => {
                let at = Some(at + start as u64);
                let length = addresses.len() as u64;
                extents.push(Extent { at, length });
                0
            }
            _ => return Err(unsupported()),
        };
        if step > 0 {
            self.addresses(list, addresses.to_vec(), step, spot.partition, &mut extents)?;
        }
        // The last block is not full.
        let mut left = size;
        for extent in &mut extents {
            extent.length = extent.length.min(left);
            left -= extent.length;
        }
        if left > 0 {
            return Err(unreadable());
        }
        extents.retain(|extent| extent.length > 0);
        Ok(Node {
            kind: data[27],
            extents,
            modified: date_of(&data[date..date + 12]),
            mode: mode(le32(&data, 44)),
        })
    }

    fn addresses(
        &self,
        list: &mut List,
        mut addresses: Vec<u8>,
        step: usize,
        partition: u16,
        extents: &mut Vec<Extent>,
    ) -> Result<()> {
        // If there are more than fit, the last one leads to the rest. `spend` ends any circle.
        'next: loop {
            for address in addresses.chunks_exact(step) {
                let word = le32(address, 0);
                let length = u64::from(word & 0x3fff_ffff);
                if length == 0 {
                    return Ok(());
                }
                let spot = match step {
                    8 => Spot {
                        block: le32(address, 4),
                        partition,
                    },
                    _ => Spot::parse(address),
                };
                match word >> 30 {
                    0 => self.locate(list, spot, length, extents)?,
                    3 => {
                        let data = self.read(list, spot)?;
                        let end = 24usize.saturating_add(le32(&data, 20) as usize);
                        if tag(&data) != Some(MORE_EXTENTS) {
                            return Err(unreadable());
                        }
                        addresses = data.get(24..end).ok_or_else(unreadable)?.to_vec();
                        continue 'next;
                    }
                    // Nothing was ever written there.
                    _ => extents.push(Extent { at: None, length }),
                }
            }
            return Ok(());
        }
    }

    /// Everything in a folder or link, which has to fit into memory.
    fn contents(&self, list: &mut List, node: &Node) -> Result<Vec<u8>> {
        let mut all = Vec::new();
        for extent in &node.extents {
            let at = extent.at.ok_or_else(unreadable)?;
            all.extend(list.read(at, extent.length)?);
        }
        Ok(all)
    }

    fn read_folder(
        &self,
        list: &mut List,
        folder: &Node,
        path: &str,
    ) -> Result<Vec<(Node, String)>> {
        let data = self.contents(list, folder)?;
        let mut rest = &data[..];
        let mut inside = Vec::new();
        while rest.len() >= 38 {
            if tag(rest) != Some(NAME) {
                return Err(unreadable());
            }
            let flags = rest[18];
            let start = 38 + usize::from(le16(rest, 36));
            let end = start + usize::from(rest[19]);
            let name = rest.get(start..end).ok_or_else(unreadable)?;
            let spot = Spot::parse(&rest[20..]);
            rest = rest.get(end.next_multiple_of(4)..).unwrap_or_default();
            // Deleted, or the folder above.
            if flags & (4 | 8) != 0 {
                continue;
            }
            let name = text(name).ok_or_else(unreadable)?;
            let node = self.node(list, spot)?;
            let contents = match node.kind {
                FOLDER => Contents::Folder,
                FILE | OLD_FILE => Contents::File(node.extents.clone()),
                LINK => {
                    let length: u64 = node.extents.iter().map(|extent| extent.length).sum();
                    if length > LONGEST_LINK {
                        return Err(Error::damaged(format!("the link “{name}” is too long")));
                    }
                    let data = self.contents(list, &node)?;
                    // macOS writes the text as it is instead of its parts.
                    Contents::Link(link(&data).unwrap_or(data))
                }
                _ => {
                    list.note(path, &name);
                    continue;
                }
            };
            let about = About {
                contents,
                modified: node.modified,
                mode: Some(node.mode),
            };
            let path = list.add(path, &name, about)?;
            if node.kind == FOLDER {
                inside.push((node, path));
            }
        }
        Ok(inside)
    }
}

/// The first byte says how many bits each character has.
fn text(data: &[u8]) -> Option<String> {
    match data {
        [8, text @ ..] => Some(text.iter().map(|&b| char::from(b)).collect()),
        [16, text @ ..] => Some(utf16(text)),
        _ => None,
    }
}

/// A list of names, each with a kind. `None` if it is something else.
fn link(mut data: &[u8]) -> Option<Vec<u8>> {
    let mut link = String::new();
    while let [kind, length, _, _, rest @ ..] = data
        && let Some(name) = rest.get(..usize::from(*length))
    {
        if !link.is_empty() && !link.ends_with('/') {
            link.push('/');
        }
        match kind {
            1 | 2 => link.push('/'),
            3 => link.push_str(".."),
            4 => link.push('.'),
            5 => link.push_str(&text(name)?),
            _ => return None,
        }
        data = &rest[name.len()..];
    }
    data.is_empty().then(|| link.into_bytes())
}

fn date_of(data: &[u8]) -> Option<i64> {
    // The lower twelve bits are the minutes from UTC, with a sign.
    let offset = i64::from((le16(data, 0) << 4) as i16 >> 4);
    let offset = if offset.abs() > 1440 { 0 } else { offset };
    let year = i64::from(le16(data, 2) as i16);
    let [month, day, hour, minute, second] = [4, 5, 6, 7, 8].map(|i| i64::from(data[i]));
    seconds([year, month, day, hour, minute, second], offset)
}

/// Five bits for everyone else, the group and the owner. The lower three are as on Unix.
fn mode(permissions: u32) -> u32 {
    let of = |shift: u32| permissions >> shift & 7;
    of(10) << 6 | of(5) << 3 | of(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_links() {
        assert_eq!(text(b"\x08caf\xe9").unwrap(), "café");
        assert_eq!(text(&[16, 0x20, 0xac]).unwrap(), "€");
        assert!(text(&[]).is_none() && text(&[9, 1]).is_none());
        let parts = [&[3, 0, 0, 0][..], &[5, 2, 0, 0, 8, b'a'], &[4, 0, 0, 0]];
        assert_eq!(link(&parts.concat()).unwrap(), b"../a/.");
        assert_eq!(link(&[2, 0, 0, 0, 5, 2, 0, 0, 8, b'a']).unwrap(), b"/a");
        assert!(link(&[5, 9, 0, 0, 8]).is_none() && link(b"../a b").is_none());
    }

    #[test]
    fn dates_and_permissions() {
        let date = |zone: i16| {
            let mut date = [0, 0, 0xb2, 7, 1, 1, 2, 0, 0, 0, 0, 0];
            date[..2].copy_from_slice(&((zone as u16 & 0xfff) | 0x1000).to_le_bytes());
            date_of(&date)
        };
        assert_eq!(date(120), Some(0));
        assert_eq!(date(-60), Some(3 * 3600));
        assert_eq!(date(-2047), Some(2 * 3600));
        assert_eq!(mode(0b00111_00101_00100), 0o754);
    }
}
