//! Deflate, the compression in ZIP and GZ files, one chunk at a time.

use std::io;

use flate2::{Compress, Compression, FlushCompress, Status};

use crate::create::Level;

const SAMPLE: usize = 16 << 10;

/// One worker's compressors, reused for every chunk.
pub(crate) struct Deflater {
    normal: Compress,
    probe: Compress,
    copy: Compress,
}

impl Deflater {
    pub(crate) fn new(level: Level) -> Self {
        let level = match level {
            Level::Fast => 1,
            Level::Normal => 6,
            Level::Best => 9,
        };
        Self {
            normal: Compress::new(Compression::new(level), false),
            probe: Compress::new(Compression::new(1), false),
            copy: Compress::new(Compression::new(0), false),
        }
    }

    /// Data that doesn't get smaller is only wrapped, which is much faster.
    pub(crate) fn chunk(
        &mut self,
        input: &[u8],
        last: bool,
        compressible: bool,
    ) -> io::Result<Vec<u8>> {
        let with = if compressible {
            &mut self.normal
        } else {
            &mut self.copy
        };
        deflate(with, input, last)
    }

    /// Photos, videos and archives don't get smaller. Trying a sample saves most of the work.
    pub(crate) fn compressible(&mut self, input: &[u8]) -> bool {
        if input.len() < SAMPLE * 2 {
            return true;
        }
        // One sample can hit an odd spot, such as a header, so take three.
        let last = input.len() - SAMPLE;
        [0, last / 2, last].into_iter().any(|at| {
            let sample = &input[at..at + SAMPLE];
            deflate(&mut self.probe, sample, true).is_ok_and(|d| d.len() < SAMPLE / 100 * 97)
        })
    }
}

/// Compresses one chunk. Unless it is the last, the output ends on a byte boundary without an
/// end mark, so the next chunk can simply follow.
fn deflate(with: &mut Compress, input: &[u8], last: bool) -> io::Result<Vec<u8>> {
    with.reset();
    let flush = if last {
        FlushCompress::Finish
    } else {
        FlushCompress::Sync
    };
    // Enough for data that does not compress: a few bytes for every 16 KB block.
    let mut output = Vec::with_capacity(input.len() + input.len() / 1000 + 128);
    loop {
        let used = with.total_in() as usize;
        let status = with.compress_vec(&input[used..], &mut output, flush)?;
        let full = output.len() == output.capacity();
        let done = match status {
            Status::StreamEnd => true,
            // A flush is complete once it leaves room in the buffer.
            _ => !last && with.total_in() as usize == input.len() && !full,
        };
        if done {
            // Results wait in memory for their turn.
            if output.capacity() > output.len() * 2 {
                output.shrink_to_fit();
            }
            return Ok(output);
        }
        output.reserve(64 << 10);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn noise(length: usize) -> Vec<u8> {
        let mut x = 0x9e37_79b9_7f4a_7c15u64;
        (0..length)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                (x >> 32) as u8
            })
            .collect()
    }

    #[test]
    fn chunks_join_into_one_stream() {
        let text = b"the quick brown fox ".repeat(5000);
        let random = noise(70_000);
        let parts: [&[u8]; 6] = [&text, &random, b"", &text[..1], &random[..65_535], &text];
        for level in [0, 1, 6] {
            let mut with = Compress::new(Compression::new(level), false);
            let mut stream = Vec::new();
            for (i, part) in parts.iter().enumerate() {
                stream.extend(deflate(&mut with, part, i + 1 == parts.len()).unwrap());
            }
            let mut back = Vec::new();
            flate2::read::DeflateDecoder::new(&stream[..])
                .read_to_end(&mut back)
                .unwrap();
            assert!(back == parts.concat(), "level {level}");
        }
    }

    #[test]
    fn the_sample_tells_text_from_noise() {
        let mut deflater = Deflater::new(Level::Normal);
        assert!(!deflater.compressible(&noise(100_000)));
        assert!(deflater.compressible(&b"hello world ".repeat(10_000)));
        // Noise with text only at the end.
        let mut mixed = noise(100_000);
        mixed.extend(b"hello world ".repeat(2000));
        assert!(deflater.compressible(&mixed));
    }
}
