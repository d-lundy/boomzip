//! The formats that compress one stream: GZ, bzip2, XZ and Zstandard.

use std::io::{self, BufRead, Read};

use flate2::bufread::MultiGzDecoder;

/// The most memory one decoder may use without asking. An archive can ask for far more than it
/// needs.
pub(crate) const MOST_MEMORY: u64 = 1 << 30;

/// How LZMA data starts, with the settings that everybody uses.
pub(crate) const LZMA: u8 = 0x5d;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Packing {
    Gz,
    Bz2,
    Xz,
    Zst,
}

impl Packing {
    pub(crate) fn detect(start: &[u8]) -> Option<Self> {
        match start {
            [0x1f, 0x8b, 8, ..] => Some(Self::Gz),
            // The size digit is followed by the mark of the first block, or of the end.
            [b'B', b'Z', b'h', b'1'..=b'9', 0x31, 0x41, 0x59, 0x26, ..]
            | [b'B', b'Z', b'h', b'1'..=b'9', 0x17, 0x72, 0x45, 0x38, ..] => Some(Self::Bz2),
            [0xfd, b'7', b'z', b'X', b'Z', 0, ..] => Some(Self::Xz),
            [0x28, 0xb5, 0x2f, 0xfd, ..] => Some(Self::Zst),
            _ => None,
        }
    }

    /// The endings of a TAR file packed this way.
    pub(crate) fn tar_endings(self) -> &'static [&'static str] {
        match self {
            Self::Gz => &[".tar.gz", ".tgz"],
            Self::Bz2 => &[".tar.bz2", ".tbz2", ".tbz"],
            Self::Xz => &[".tar.xz", ".txz"],
            Self::Zst => &[".tar.zst", ".tzst"],
        }
    }

    pub(crate) fn reader<'a>(
        self,
        mut packed: impl BufRead + Send + 'a,
        most_memory: u64,
    ) -> io::Result<Box<dyn Read + Send + 'a>> {
        Ok(match self {
            Self::Gz => Box::new(MultiGzDecoder::new(packed)),
            Self::Bz2 => Box::new(bzip2::bufread::MultiBzDecoder::new(packed)),
            // Old DEB and RPM files have LZMA data without the frame that XZ put around it later.
            Self::Xz if packed.fill_buf()?.first() == Some(&LZMA) => Box::new(
                lzma_rust2::LzmaReader::new_mem_limit(packed, in_kb(most_memory), None)?,
            ),
            Self::Xz => Box::new(lzma_rust2::XzReader::new_mem_limit(
                packed,
                true,
                in_kb(most_memory),
            )),
            Self::Zst => {
                let mut reader = zstd::stream::read::Decoder::with_buffer(packed)?;
                reader.window_log_max(window_log(most_memory))?;
                Box::new(reader)
            }
        })
    }
}

/// A limit as the XZ decoder takes it.
pub(crate) fn in_kb(memory: u64) -> u32 {
    u32::try_from(memory >> 10).unwrap_or(u32::MAX)
}

/// A limit as the Zstandard decoder takes it. The format's own limit is 2 GB.
pub(crate) fn window_log(memory: u64) -> u32 {
    memory.ilog2().min(31)
}

/// Whether a decoder gave up because the archive asks for too much memory.
pub(crate) fn wants_too_much(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::OutOfMemory || error.to_string().contains("too much memory")
}
