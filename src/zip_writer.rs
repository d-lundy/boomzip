//! Writes the ZIP container. Compression happens elsewhere; this takes finished bytes.
//!
//! Every header carries its real sizes (no data descriptors), because some programs refuse
//! archives without them. A header whose sizes aren't known yet is filled in afterwards.

use std::io::{self, Seek, SeekFrom, Write};

use crate::time::to_dos;

pub(crate) const STORED: u16 = 0;
pub(crate) const DEFLATED: u16 = 8;

const MAX32: u32 = u32::MAX;
const UTF8: u16 = 1 << 11;
const LOCKED: u16 = 1;
/// Stands in for the real method, which moves to an extra field.
const AES: u16 = 99;
const LOCAL_HEADER: u64 = 30;

/// What is known about an item before its data is written.
#[derive(Clone, Copy)]
pub(crate) struct Item<'a> {
    /// Ends with `/` for a folder.
    pub name: &'a [u8],
    /// Full Unix mode, including the file type.
    pub mode: u32,
    pub modified: i64,
    /// The data is encrypted with AES-256.
    pub locked: bool,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Sizes {
    pub crc: u32,
    pub raw: u64,
    pub packed: u64,
}

struct Record {
    name: Vec<u8>,
    mode: u32,
    modified: i64,
    method: u16,
    sizes: Sizes,
    offset: u64,
    wide: bool,
    locked: bool,
}

pub(crate) struct ZipWriter<W> {
    out: W,
    position: u64,
    records: Vec<Record>,
    /// Records of items that were copied from another archive, and how many.
    kept: (Vec<u8>, u64),
    comment: Vec<u8>,
}

/// An item whose header is still waiting for its sizes.
#[must_use]
pub(crate) struct Open {
    data_start: u64,
}

impl<W: Write + Seek> ZipWriter<W> {
    pub(crate) fn new(out: W) -> Self {
        Self {
            out,
            position: 0,
            records: Vec::new(),
            kept: (Vec::new(), 0),
            comment: Vec::new(),
        }
    }

    /// Goes on after `position` bytes of items whose finished records are in `kept`.
    pub(crate) fn go_on(
        out: W,
        position: u64,
        kept: Vec<u8>,
        count: u64,
        comment: Vec<u8>,
    ) -> Self {
        Self {
            position,
            kept: (kept, count),
            comment,
            ..Self::new(out)
        }
    }

    /// Adds an item whose compressed data is complete.
    pub(crate) fn add(
        &mut self,
        item: Item,
        method: u16,
        crc: u32,
        raw: u64,
        data: &[u8],
    ) -> io::Result<()> {
        let sizes = Sizes {
            crc,
            raw,
            packed: data.len() as u64,
        };
        self.header(item, method, sizes, needs_wide(sizes))?;
        self.data(data)
    }

    /// Starts an item whose data follows in pieces. `expected` is the size it should have.
    pub(crate) fn open(&mut self, item: Item, method: u16, expected: u64) -> io::Result<Open> {
        // Leaves room for data that grows while being compressed.
        let wide = expected >= u64::from(MAX32) - (64 << 20);
        self.header(item, method, Sizes::default(), wide)?;
        Ok(Open {
            data_start: self.position,
        })
    }

    pub(crate) fn data(&mut self, data: &[u8]) -> io::Result<()> {
        self.out.write_all(data)?;
        self.position += data.len() as u64;
        Ok(())
    }

    /// Ends an item started with `open` and fills in its header.
    pub(crate) fn close(&mut self, open: Open, crc: u32, raw: u64) -> io::Result<()> {
        let end = self.position;
        let record = self.records.last_mut().expect("an item is open");
        record.sizes = Sizes {
            crc,
            raw,
            packed: end - open.data_start,
        };
        if needs_wide(record.sizes) && !record.wide {
            return Err(io::Error::other("the file grew too much"));
        }
        let mut header = Vec::new();
        record.write_local(&mut header);
        self.out.seek(SeekFrom::Start(record.offset))?;
        self.out.write_all(&header)?;
        self.out.seek(SeekFrom::Start(end))?;
        Ok(())
    }

    fn header(&mut self, item: Item, method: u16, sizes: Sizes, wide: bool) -> io::Result<()> {
        if item.name.len() > usize::from(u16::MAX) {
            return Err(io::Error::other("the name is too long for a ZIP file"));
        }
        let record = Record {
            name: item.name.to_vec(),
            mode: item.mode,
            modified: item.modified,
            method,
            sizes,
            offset: self.position,
            wide,
            locked: item.locked,
        };
        let mut header = Vec::with_capacity(LOCAL_HEADER as usize + item.name.len() + 32);
        record.write_local(&mut header);
        self.records.push(record);
        self.data(&header)
    }

    /// Writes the directory at the end of the archive.
    pub(crate) fn finish(mut self) -> io::Result<W> {
        let start = self.position;
        let records = std::mem::take(&mut self.records);
        let (mut buffer, kept) = std::mem::take(&mut self.kept);
        for record in &records {
            record.write_central(&mut buffer);
            if buffer.len() >= 1 << 16 {
                self.data(&buffer)?;
                buffer.clear();
            }
        }
        self.data(&buffer)?;
        let mut end = Vec::new();
        let count = kept + records.len() as u64;
        write_end(&mut end, count, start, self.position, &self.comment);
        self.data(&end)?;
        self.out.flush()?;
        Ok(self.out)
    }
}

fn needs_wide(sizes: Sizes) -> bool {
    sizes.raw >= MAX32.into() || sizes.packed >= MAX32.into()
}

fn narrow(value: u64) -> u32 {
    value.min(MAX32.into()) as u32
}

fn put16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

impl Record {
    /// The fields both headers share, from "version needed" to the name's length.
    fn write_common(&self, out: &mut Vec<u8>, version: u16, sizes: Sizes) {
        let (date, time) = to_dos(self.modified);
        let utf8 = !self.name.is_ascii() && std::str::from_utf8(&self.name).is_ok();
        let flags = if utf8 { UTF8 } else { 0 } | if self.locked { LOCKED } else { 0 };
        put16(out, if self.locked { 51 } else { version });
        put16(out, flags);
        put16(out, if self.locked { AES } else { self.method });
        put16(out, time);
        put16(out, date);
        // The checksum of encrypted data would say something about it. Encryption has its own.
        put32(out, if self.locked { 0 } else { sizes.crc });
        put32(out, narrow(sizes.packed));
        put32(out, narrow(sizes.raw));
        put16(out, self.name.len() as u16);
    }

    fn write_lock(&self, out: &mut Vec<u8>) {
        if self.locked {
            put16(out, 0x9901);
            put16(out, 7);
            put16(out, 2);
            out.extend_from_slice(b"AE\x03");
            put16(out, self.method);
        }
    }

    fn write_timestamp(&self, out: &mut Vec<u8>) {
        if let Ok(modified) = i32::try_from(self.modified) {
            put16(out, 0x5455);
            put16(out, 5);
            out.push(1);
            put32(out, modified as u32);
            // Finder only reads this older field. Without it, summer dates are an hour off.
            put16(out, 0x5855);
            put16(out, 8);
            put32(out, modified as u32); // last opened
            put32(out, modified as u32);
        }
    }

    fn write_local(&self, out: &mut Vec<u8>) {
        let mut extra = Vec::new();
        let mut shown = self.sizes;
        if self.wide {
            put16(&mut extra, 1);
            put16(&mut extra, 16);
            put64(&mut extra, self.sizes.raw);
            put64(&mut extra, self.sizes.packed);
            shown.raw = MAX32.into();
            shown.packed = MAX32.into();
        }
        self.write_lock(&mut extra);
        self.write_timestamp(&mut extra);
        put32(out, 0x0403_4b50);
        self.write_common(out, if self.wide { 45 } else { 20 }, shown);
        put16(out, extra.len() as u16);
        out.extend_from_slice(&self.name);
        out.extend_from_slice(&extra);
    }

    fn write_central(&self, out: &mut Vec<u8>) {
        let mut extra = wide_extra(&[self.sizes.raw, self.sizes.packed, self.offset]);
        let version = if self.wide || !extra.is_empty() {
            45
        } else {
            20
        };
        self.write_lock(&mut extra);
        self.write_timestamp(&mut extra);
        put32(out, 0x0201_4b50);
        put16(out, 3 << 8 | version); // Made on Unix, so the mode below counts.
        self.write_common(out, version, self.sizes);
        put16(out, extra.len() as u16);
        put16(out, 0); // comment
        put16(out, 0); // disk
        put16(out, 0); // internal attributes
        let folder = u32::from(self.name.ends_with(b"/")) << 4;
        put32(out, self.mode << 16 | folder);
        put32(out, narrow(self.offset));
        out.extend_from_slice(&self.name);
        out.extend_from_slice(&extra);
    }
}

fn write_end(out: &mut Vec<u8>, count: u64, start: u64, end: u64, comment: &[u8]) {
    let size = end - start;
    if count >= 0xffff || size >= MAX32.into() || start >= MAX32.into() {
        put32(out, 0x0606_4b50);
        put64(out, 44);
        put16(out, 3 << 8 | 45);
        put16(out, 45);
        put32(out, 0);
        put32(out, 0);
        put64(out, count);
        put64(out, count);
        put64(out, size);
        put64(out, start);

        put32(out, 0x0706_4b50);
        put32(out, 0);
        put64(out, end);
        put32(out, 1);
    }
    let count = count.min(0xffff) as u16;
    put32(out, 0x0605_4b50);
    put16(out, 0);
    put16(out, 0);
    put16(out, count);
    put16(out, count);
    put32(out, narrow(size));
    put32(out, narrow(start));
    put16(out, comment.len() as u16);
    out.extend_from_slice(comment);
}

/// The field for those of the values that don't fit elsewhere, or nothing.
pub(crate) fn wide_extra(values: &[u64]) -> Vec<u8> {
    let mut large = Vec::new();
    for &value in values.iter().filter(|value| **value >= MAX32.into()) {
        put64(&mut large, value);
    }
    let mut extra = Vec::new();
    if !large.is_empty() {
        put16(&mut extra, 1);
        put16(&mut extra, large.len() as u16);
        extra.extend_from_slice(&large);
    }
    extra
}

#[cfg(test)]
mod tests {
    use super::*;
    use rawzip::ZipArchive;
    use std::io::Cursor;

    const FILE: Item = Item {
        name: b"file",
        mode: 0o100_640,
        modified: 1_766_500_001,
        locked: false,
    };

    #[test]
    fn an_opened_item_gets_its_sizes_afterwards() {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        let open = zip.open(FILE, STORED, 5).unwrap();
        zip.data(b"he").unwrap();
        zip.data(b"llo").unwrap();
        zip.close(open, crc32fast::hash(b"hello"), 5).unwrap();
        zip.add(FILE, STORED, crc32fast::hash(b"x"), 1, b"x")
            .unwrap();
        let bytes = zip.finish().unwrap().into_inner();

        let archive = ZipArchive::from_slice(&bytes).unwrap();
        let entries: Vec<_> = archive.entries().map(|e| e.unwrap()).collect();
        assert_eq!(entries.len(), 2);
        let first = archive.get_entry(entries[0].wayfinder()).unwrap();
        assert_eq!(first.data(), b"hello");
        let local = first.local_header();
        assert_eq!(local.crc32(), crc32fast::hash(b"hello"));
        assert_eq!(local.compressed_size_hint(), 5);
        assert!(!local.flags().has_data_descriptor());
        assert_eq!(entries[0].mode().value(), 0o100_640);
        let second = archive.get_entry(entries[1].wayfinder()).unwrap();
        assert_eq!(second.data(), b"x");
    }

    #[test]
    fn large_values_move_to_the_zip64_fields() {
        for (raw, packed, offset) in [
            (u64::from(MAX32) - 1, 5, 7),
            (MAX32.into(), 5, 7),
            (6 << 30, 5, 7),
            (6 << 30, 5 << 30, 7),
            (6, 5, 7 << 30),
            (6 << 30, 5 << 30, 7 << 30),
        ] {
            let sizes = Sizes {
                crc: 9,
                raw,
                packed,
            };
            let record = Record {
                name: b"big".to_vec(),
                mode: 0o100_644,
                modified: 0,
                method: DEFLATED,
                sizes,
                offset,
                wide: needs_wide(sizes),
                locked: false,
            };
            let mut bytes = Vec::new();
            record.write_central(&mut bytes);
            let end = bytes.len() as u64;
            write_end(&mut bytes, 1, 0, end, b"");
            let archive = ZipArchive::from_slice(&bytes).unwrap();
            let entry = archive.entries().next().unwrap().unwrap();
            assert_eq!(entry.uncompressed_size_hint(), raw);
            assert_eq!(entry.compressed_size_hint(), packed);
            assert_eq!(entry.local_header_offset(), offset);
        }
    }

    #[test]
    fn a_wide_local_header_keeps_its_length_when_filled_in() {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        let open = zip.open(FILE, STORED, 5 << 30).unwrap();
        zip.data(b"tiny after all").unwrap();
        zip.close(open, crc32fast::hash(b"tiny after all"), 14)
            .unwrap();
        let bytes = zip.finish().unwrap().into_inner();
        let archive = ZipArchive::from_slice(&bytes).unwrap();
        let entry = archive.entries().next().unwrap().unwrap();
        let entry = archive.get_entry(entry.wayfinder()).unwrap();
        assert_eq!(entry.data(), b"tiny after all");
        assert_eq!(entry.local_header().uncompressed_size_hint(), 14);
    }

    #[test]
    fn a_name_that_is_too_long_is_refused() {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        let name = vec![b'a'; 70_000];
        let item = Item {
            name: &name,
            ..FILE
        };
        assert!(zip.add(item, STORED, 0, 0, b"").is_err());
    }
}
