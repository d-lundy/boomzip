//! LZX, the strongest compression in CAB files. It works on frames of 32 KB. Matches reach back
//! into earlier frames, and Huffman codes stay in use until the next block brings changes to them.

pub(crate) const FRAME: usize = 32 << 10;

const LITERALS: usize = 256;
const LENGTHS: usize = 249;
const SHORTEST_MATCH: usize = 2;
/// Codes up to this long are looked up in one step.
const QUICK_BITS: u32 = 10;
const LONGEST_CODE: usize = 16;
/// Addresses in programs are only changed in the first gigabyte.
const MOST_TRANSLATED: usize = 1 << 30;

/// The data is damaged. No decoder can say more.
#[derive(Debug, PartialEq)]
pub(crate) struct Damaged;

type Result<T> = std::result::Result<T, Damaged>;

/// Bits come in pairs of bytes, the second byte first, and each from the top.
struct Bits<'a> {
    /// Starts with a pair, which can be anywhere in a file: stored bytes come one by one.
    data: &'a [u8],
    /// Position of the next bit.
    at: usize,
}

impl<'a> Bits<'a> {
    /// The next 16 bits. After the end come zeros, and `check` finds out about it.
    fn peek(&self) -> u32 {
        let byte = |i: usize| u32::from(self.data.get(i).copied().unwrap_or(0));
        let at = self.at / 16 * 2;
        let both = match self.data.get(at..at + 4) {
            Some(&[a, b, c, d]) => u32::from_be_bytes([b, a, d, c]),
            _ => byte(at + 1) << 24 | byte(at) << 16 | byte(at + 3) << 8 | byte(at + 2),
        };
        both << (self.at % 16) >> 16
    }

    /// At most 16.
    fn take(&mut self, count: u32) -> u32 {
        let bits = self.peek() >> (16 - count);
        self.at += count as usize;
        bits
    }

    fn check(&self) -> Result<()> {
        match self.at <= self.data.len().next_multiple_of(2) * 8 {
            true => Ok(()),
            false => Err(Damaged),
        }
    }

    /// Leaves out this many pairs from the start.
    fn skip(&mut self, pairs: usize) {
        self.data = self.data.get(pairs * 2..).unwrap_or_default();
        self.at = 0;
    }

    /// Goes on to whole bytes. There is always at least one bit of padding.
    fn align(&mut self) {
        self.skip(self.at / 16 + 1);
    }

    /// Only after `align`, or at the start.
    fn bytes(&mut self, count: usize) -> Result<&'a [u8]> {
        let (bytes, rest) = self.data.split_at_checked(count).ok_or(Damaged)?;
        self.data = rest;
        Ok(bytes)
    }
}

/// A Huffman code, given by how many bits each symbol has.
struct Code {
    /// The symbol and its length, by the next bits. A length of zero means it is longer.
    quick: Vec<(u16, u8)>,
    /// By length: the first code after those of this length, moved to the top of 16 bits.
    ends: [u32; LONGEST_CODE + 1],
    /// By length: what to add to a code to get its place in `symbols`.
    places: [i32; LONGEST_CODE + 1],
    symbols: Vec<u16>,
}

impl Code {
    fn new(lengths: &[u8]) -> Result<Self> {
        let mut code = Self {
            quick: vec![(0, 0); 1 << QUICK_BITS],
            ends: [0; LONGEST_CODE + 1],
            places: [0; LONGEST_CODE + 1],
            symbols: Vec::with_capacity(lengths.len()),
        };
        let mut next = 0u32;
        for length in 1..=LONGEST_CODE {
            next <<= 1;
            code.places[length] = code.symbols.len() as i32 - next as i32;
            let of_length = lengths.iter().enumerate();
            for (symbol, _) in of_length.filter(|&(_, &l)| usize::from(l) == length) {
                if next >> length != 0 {
                    return Err(Damaged);
                }
                if let Some(free) = QUICK_BITS.checked_sub(length as u32) {
                    let from = (next << free) as usize;
                    code.quick[from..from + (1 << free)].fill((symbol as u16, length as u8));
                }
                code.symbols.push(symbol as u16);
                next += 1;
            }
            code.ends[length] = next << (LONGEST_CODE - length);
        }
        Ok(code)
    }

    fn next(&self, bits: &mut Bits) -> Result<usize> {
        let ahead = bits.peek();
        let (symbol, length) = self.quick[(ahead >> (16 - QUICK_BITS)) as usize];
        if length > 0 {
            bits.at += usize::from(length);
            return Ok(symbol.into());
        }
        let long = QUICK_BITS as usize + 1..=LONGEST_CODE;
        let length = long.into_iter().find(|&l| ahead < self.ends[l]);
        let length = length.ok_or(Damaged)?;
        let place = (ahead >> (LONGEST_CODE - length)) as i32 + self.places[length];
        let symbol = self.symbols.get(place as usize).ok_or(Damaged)?;
        bits.at += length;
        Ok((*symbol).into())
    }
}

enum Block {
    /// With the code for the last three bits of a distance, if it has one.
    Packed(Option<Code>),
    Stored,
}

pub(crate) struct Lzx {
    window: Vec<u8>,
    /// Where the next byte goes.
    at: usize,
    frame: Vec<u8>,
    /// How much came out before this frame.
    total: usize,
    recent: [usize; 3],
    main_lengths: Vec<u8>,
    length_lengths: [u8; LENGTHS],
    main: Code,
    lengths: Code,
    block: Block,
    left: usize,
    /// The last block was stored and had an odd size, so one more byte follows.
    is_odd: bool,
    has_started: bool,
    /// What the last frame didn't use. The frames are really one stream, so it belongs to the next.
    rest: Vec<u8>,
    /// The size of the program whose addresses were changed, or 0.
    translated: i32,
}

/// How many bits a distance has in addition to its slot.
fn extra_bits(slot: usize) -> u32 {
    (slot / 2).saturating_sub(1).min(17) as u32
}

/// The smallest distance of a slot, plus two.
fn slot_start(slot: usize) -> usize {
    (0..slot).map(|slot| 1 << extra_bits(slot)).sum()
}

impl Lzx {
    /// `None` if there is no such window. They go from 32 KB to 2 MB.
    pub(crate) fn new(window_bits: u32) -> Option<Self> {
        let slots = match window_bits {
            15..=19 => window_bits as usize * 2,
            20 => 42,
            21 => 50,
            _ => return None,
        };
        let nothing = || Code::new(&[]).expect("nothing is wrong with it");
        Some(Self {
            window: vec![0; 1 << window_bits],
            at: 0,
            frame: Vec::with_capacity(FRAME),
            total: 0,
            recent: [1; 3],
            main_lengths: vec![0; LITERALS + slots * 8],
            length_lengths: [0; LENGTHS],
            main: nothing(),
            lengths: nothing(),
            block: Block::Stored,
            left: 0,
            is_odd: false,
            has_started: false,
            rest: Vec::new(),
            translated: 0,
        })
    }

    /// Unpacks the next frame, which has `size` bytes.
    pub(crate) fn next(&mut self, packed: &[u8], size: usize) -> Result<&[u8]> {
        if size > FRAME {
            return Err(Damaged);
        }
        let mut data = std::mem::take(&mut self.rest);
        data.extend_from_slice(packed);
        let mut bits = Bits { data: &data, at: 0 };
        if !self.has_started {
            self.has_started = true;
            if bits.take(1) == 1 {
                self.translated = (bits.take(16) << 16 | bits.take(16)) as i32;
            }
        }
        let start = self.at;
        let mut wanted = size;
        while wanted > 0 {
            if self.left == 0 {
                self.start_block(&mut bits)?;
            }
            let now = wanted.min(self.left);
            if let Block::Stored = self.block {
                let mask = self.window.len() - 1;
                for &byte in bits.bytes(now)? {
                    self.window[self.at] = byte;
                    self.at = (self.at + 1) & mask;
                }
            } else {
                self.unpack(&mut bits, now)?;
                bits.check()?;
            }
            wanted -= now;
            self.left -= now;
        }
        bits.skip(bits.at.div_ceil(16));
        // At most the byte after an odd size is expected.
        if bits.data.len() > FRAME {
            return Err(Damaged);
        }
        self.rest = bits.data.to_vec();

        self.frame.clear();
        let first = size.min(self.window.len() - start);
        self.frame
            .extend_from_slice(&self.window[start..start + first]);
        self.frame.extend_from_slice(&self.window[..size - first]);
        if self.translated != 0 && self.total < MOST_TRANSLATED {
            translate(&mut self.frame, self.total as i32, self.translated);
        }
        self.total += size;
        Ok(&self.frame)
    }

    fn start_block(&mut self, bits: &mut Bits) -> Result<()> {
        if std::mem::take(&mut self.is_odd) {
            bits.bytes(1)?;
        }
        let kind = bits.take(3);
        self.left = (bits.take(16) << 8 | bits.take(8)) as usize;
        if self.left == 0 {
            return Err(Damaged);
        }
        match kind {
            1 | 2 => {
                let mut low = None;
                if kind == 2 {
                    let mut lengths = [0; 8];
                    lengths.fill_with(|| bits.take(3) as u8);
                    low = Some(Code::new(&lengths)?);
                }
                let (literals, matches) = self.main_lengths.split_at_mut(LITERALS);
                change_lengths(bits, literals)?;
                change_lengths(bits, matches)?;
                self.main = Code::new(&self.main_lengths)?;
                change_lengths(bits, &mut self.length_lengths)?;
                self.lengths = Code::new(&self.length_lengths)?;
                self.block = Block::Packed(low);
            }
            3 => {
                bits.align();
                for recent in &mut self.recent {
                    let number = bits.bytes(4)?.try_into().expect("four bytes");
                    *recent = u32::from_le_bytes(number) as usize;
                }
                self.is_odd = self.left % 2 == 1;
                self.block = Block::Stored;
            }
            _ => return Err(Damaged),
        }
        bits.check()
    }

    fn unpack(&mut self, bits: &mut Bits, count: usize) -> Result<()> {
        let Block::Packed(low) = &self.block else {
            return Err(Damaged);
        };
        let window = &mut self.window[..];
        let mask = window.len() - 1;
        let mut left = count;
        while left > 0 {
            let symbol = self.main.next(bits)?;
            let Some(symbol) = symbol.checked_sub(LITERALS) else {
                window[self.at] = symbol as u8;
                self.at = (self.at + 1) & mask;
                left -= 1;
                continue;
            };
            let mut length = symbol % 8 + SHORTEST_MATCH;
            if symbol % 8 == 7 {
                length += self.lengths.next(bits)?;
            }
            let slot = symbol / 8;
            if slot < 3 {
                self.recent.swap(0, slot);
            } else {
                let extra = extra_bits(slot);
                let more = match low {
                    Some(low) if extra >= 3 => {
                        let high = take_long(bits, extra - 3) << 3;
                        high + low.next(bits)?
                    }
                    _ => take_long(bits, extra),
                };
                let distance = slot_start(slot) - 2 + more;
                self.recent = [distance, self.recent[0], self.recent[1]];
            }
            let distance = self.recent[0];
            // A match never goes on in the next frame.
            left = left.checked_sub(length).ok_or(Damaged)?;
            if distance == 0 || distance > window.len() {
                return Err(Damaged);
            }
            let from = self.at.wrapping_sub(distance) & mask;
            let is_simple = from.max(self.at) + length <= window.len();
            if is_simple && distance >= length {
                window.copy_within(from..from + length, self.at);
            } else {
                for i in 0..length {
                    window[(self.at + i) & mask] = window[(from + i) & mask];
                }
            }
            self.at = (self.at + length) & mask;
        }
        Ok(())
    }
}

/// Up to 17 bits.
fn take_long(bits: &mut Bits, count: u32) -> usize {
    let high = count.saturating_sub(16);
    let first = bits.take(high) as usize;
    first << 16.min(count - high) | bits.take(count - high) as usize
}

/// Only the differences to the lengths before are stored, and those are packed as well.
fn change_lengths(bits: &mut Bits, lengths: &mut [u8]) -> Result<()> {
    let mut packed = [0; 20];
    packed.fill_with(|| bits.take(4) as u8);
    let code = Code::new(&packed)?;
    let changed = |before: u8, by: usize| ((17 + usize::from(before) - by) % 17) as u8;
    let mut at = 0;
    while at < lengths.len() {
        let symbol = code.next(bits)?;
        let (count, length) = match symbol {
            17 => (bits.take(4) + 4, 0),
            18 => (bits.take(5) + 20, 0),
            19 => {
                let count = bits.take(1) + 4;
                let by = code.next(bits)?;
                if by > 16 {
                    return Err(Damaged);
                }
                (count, changed(lengths[at], by))
            }
            by => (1, changed(lengths[at], by)),
        };
        let run = lengths.get_mut(at..at + count as usize).ok_or(Damaged)?;
        run.fill(length);
        at += count as usize;
    }
    Ok(())
}

/// Programs jump by distances, which are different in every place. They were changed to addresses,
/// which are often the same and so pack better. This changes them back.
fn translate(frame: &mut [u8], start: i32, size: i32) {
    let mut at = 0;
    // The last ten bytes were left alone.
    while at + 10 < frame.len() {
        if frame[at] != 0xe8 {
            at += 1;
            continue;
        }
        let here = start + at as i32;
        let place = &mut frame[at + 1..at + 5];
        let address = i32::from_le_bytes((&*place).try_into().expect("four bytes"));
        if (-here..size).contains(&address) {
            let distance = match address {
                0.. => address - here,
                _ => address + size,
            };
            place.copy_from_slice(&distance.to_le_bytes());
        }
        at += 5;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_blocks() {
        let data = [
            0x00, 0x30, 0x30, 0x00, 1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, b'a', b'b', b'c', 0,
        ];
        assert_eq!(Lzx::new(15).unwrap().next(&data, 3), Ok(&b"abc"[..]));
        assert_eq!(Lzx::new(15).unwrap().next(&data[..17], 3), Err(Damaged));
        assert_eq!(Lzx::new(15).unwrap().next(&data, FRAME + 1), Err(Damaged));
        assert!(Lzx::new(14).is_none() && Lzx::new(22).is_none());
    }

    /// Frames end anywhere in stored blocks, also between an odd size and the byte that evens it.
    #[test]
    fn stored_blocks_across_frames() {
        let head = |is_first: bool, size: u32| {
            let bits = match is_first {
                true => 3 << 28 | size << 4,
                false => 3 << 29 | size << 5,
            };
            let recent = [1u32; 3].map(u32::to_le_bytes);
            let [a, b, c, d] = u32::to_be_bytes(bits);
            [&[b, a, d, c], recent.as_flattened()].concat()
        };
        let data: Vec<u8> = (0..FRAME + 4).map(|i| (i % 251) as u8).collect();
        let packed = [
            &head(true, 1)[..],
            &data[..1],
            &[0],
            &head(false, FRAME as u32 + 1),
            &data[1..FRAME + 2],
            &[0],
            &head(false, 2),
            &data[FRAME + 2..],
        ]
        .concat();
        let ends = 34 + FRAME - 1;
        for cut in [ends, ends + 1] {
            let mut lzx = Lzx::new(15).unwrap();
            assert_eq!(lzx.next(&packed[..cut], FRAME), Ok(&data[..FRAME]));
            assert_eq!(lzx.next(&packed[cut..], 4), Ok(&data[FRAME..]));
        }
        // The first block and nothing else, with the last byte here or there.
        for cut in [17, 18] {
            let mut lzx = Lzx::new(15).unwrap();
            assert_eq!(lzx.next(&packed[..cut], 1), Ok(&data[..1]));
            let now = FRAME - 1;
            assert_eq!(lzx.next(&packed[cut..], now), Ok(&data[1..FRAME]));
        }
    }

    #[test]
    fn addresses_become_distances_again() {
        let mut frame = [0u8; 32];
        for (at, address) in [(0, 0i32), (6, 1000), (12, -5), (18, 5000)] {
            frame[at] = 0xe8;
            frame[at + 1..at + 5].copy_from_slice(&address.to_le_bytes());
        }
        // Too close to the end.
        frame[25] = 0xe8;
        let before = frame;
        translate(&mut frame, 100, 2000);
        let at = |at: usize| i32::from_le_bytes(frame[at + 1..at + 5].try_into().unwrap());
        assert_eq!((at(0), at(6), at(12), at(18)), (-100, 894, 1995, 5000));
        assert_eq!(frame[24..], before[24..]);
    }

    #[test]
    fn slots_follow_each_other() {
        assert_eq!([3, 4, 5, 6, 7].map(slot_start), [3, 4, 6, 8, 12]);
        assert_eq!([3, 4, 35, 36, 49].map(extra_bits), [0, 1, 16, 17, 17]);
        // The last one ends where the largest window does.
        assert_eq!(slot_start(50), 2 << 20);
    }

    /// Whatever it gets, it must come to an end without a crash.
    #[test]
    fn nonsense() {
        let mut x = 1u64;
        let mut random = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 32) as u8
        };
        for round in 0..3000 {
            let mut lzx = Lzx::new(15 + round % 7).unwrap();
            for _ in 0..3 {
                let mut data: Vec<u8> = (0..400).map(|_| random()).collect();
                // Start with a kind of block that exists.
                data[1] = [0x10, 0x20, 0x30][round as usize % 3];
                if lzx.next(&data, FRAME).is_err() {
                    break;
                }
            }
        }
    }
}
