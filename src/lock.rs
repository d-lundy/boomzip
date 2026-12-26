//! Passwords, and the two kinds of encryption used in ZIP files.

use std::fmt;
use std::io::{self, Read};

use aes::cipher::{Array, BlockCipherEncrypt, KeyInit};
use aes::{Aes128, Aes192, Aes256};
use hmac::{Hmac, Mac};
use sha1::Sha1;

/// Never shown, not even in debug output.
#[derive(Clone, PartialEq, Eq)]
pub struct Password(String);

impl Password {
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }

    pub(crate) fn text(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Password(…)")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Strength {
    Aes128 = 1,
    Aes192 = 2,
    Aes256 = 3,
}

impl Strength {
    pub(crate) fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::Aes128),
            2 => Some(Self::Aes192),
            3 => Some(Self::Aes256),
            _ => None,
        }
    }

    fn key_length(self) -> usize {
        8 + 8 * self as usize
    }

    fn salt_length(self) -> usize {
        self.key_length() / 2
    }

    /// How much longer encryption makes the data.
    pub(crate) fn overhead(self) -> u64 {
        (self.salt_length() + CHECK + MAC) as u64
    }
}

const CHECK: usize = 2;
const MAC: usize = 10;
const BLOCK: usize = 16;
/// Processors encrypt several blocks at once.
const BATCH: usize = 64;

enum Cipher {
    Aes128(Aes128),
    Aes192(Aes192),
    Aes256(Aes256),
}

/// AES in counter mode, as WinZip defined it, with its checksum of the encrypted data.
struct Stream {
    cipher: Cipher,
    mac: Hmac<Sha1>,
    counter: u128,
    pad: [u8; BATCH * BLOCK],
    used: usize,
}

impl Stream {
    /// Also returns the two bytes that tell a wrong password early.
    fn new(password: &Password, salt: &[u8], strength: Strength) -> (Self, [u8; CHECK]) {
        let length = strength.key_length();
        let mut keys = [0; 32 + 32 + CHECK];
        let keys = &mut keys[..length * 2 + CHECK];
        pbkdf2::pbkdf2_hmac::<Sha1>(password.0.as_bytes(), salt, 1000, keys);
        let (key, rest) = keys.split_at(length);
        let (mac_key, check) = rest.split_at(length);
        let right = "the key has the right length";
        let stream = Self {
            cipher: match strength {
                Strength::Aes128 => Cipher::Aes128(Aes128::new_from_slice(key).expect(right)),
                Strength::Aes192 => Cipher::Aes192(Aes192::new_from_slice(key).expect(right)),
                Strength::Aes256 => Cipher::Aes256(Aes256::new_from_slice(key).expect(right)),
            },
            mac: Hmac::new_from_slice(mac_key).expect("any length works"),
            counter: 1,
            pad: [0; BATCH * BLOCK],
            used: BATCH * BLOCK,
        };
        (stream, [check[0], check[1]])
    }

    /// Encrypts or decrypts, which are the same thing here.
    fn apply(&mut self, data: &mut [u8]) {
        let mut rest = data;
        while !rest.is_empty() {
            if self.used == BATCH * BLOCK {
                let (blocks, _) = Array::slice_as_chunks_mut(&mut self.pad);
                for block in blocks.iter_mut() {
                    block.copy_from_slice(&self.counter.to_le_bytes());
                    self.counter += 1;
                }
                match &self.cipher {
                    Cipher::Aes128(c) => c.encrypt_blocks(blocks),
                    Cipher::Aes192(c) => c.encrypt_blocks(blocks),
                    Cipher::Aes256(c) => c.encrypt_blocks(blocks),
                }
                self.used = 0;
            }
            let pad = &self.pad[self.used..];
            let n = pad.len().min(rest.len());
            let (now, later) = rest.split_at_mut(n);
            for (byte, pad) in now.iter_mut().zip(pad) {
                *byte ^= pad;
            }
            self.used += n;
            rest = later;
        }
    }

    fn finish(self) -> [u8; MAC] {
        let full = self.mac.finalize().into_bytes();
        full[..MAC].try_into().expect("a longer checksum")
    }
}

/// Encrypts one file for a ZIP archive with AES-256.
pub(crate) struct Locker(Stream);

impl Locker {
    /// Also returns what comes before the data.
    pub(crate) fn new(password: &Password) -> io::Result<(Self, Vec<u8>)> {
        let mut salt = [0; 16];
        getrandom::fill(&mut salt).map_err(io::Error::other)?;
        let (stream, check) = Stream::new(password, &salt, Strength::Aes256);
        Ok((Self(stream), [&salt[..], &check].concat()))
    }

    pub(crate) fn lock(&mut self, data: &mut [u8]) {
        self.0.apply(data);
        self.0.mac.update(data);
    }

    /// What comes after the data.
    pub(crate) fn finish(self) -> [u8; MAC] {
        self.0.finish()
    }
}

pub(crate) enum Opened<T> {
    WrongPassword,
    Reader(T),
}

/// Decrypts AES data. The end is an error unless the checksum matches.
pub(crate) struct AesReader<R> {
    inner: R,
    stream: Option<Stream>,
    left: u64,
}

impl<R: Read> AesReader<R> {
    /// `length` is the size of everything encryption stored, as the archive gives it.
    pub(crate) fn open(
        mut inner: R,
        length: u64,
        strength: Strength,
        password: &Password,
    ) -> io::Result<Opened<Self>> {
        let left = length.checked_sub(strength.overhead());
        let left = left.ok_or(io::ErrorKind::InvalidData)?;
        let mut start = [0; BLOCK + CHECK];
        let start = &mut start[..strength.salt_length() + CHECK];
        inner.read_exact(start)?;
        let (salt, check) = start.split_at(strength.salt_length());
        let (stream, expected) = Stream::new(password, salt, strength);
        if expected != check {
            return Ok(Opened::WrongPassword);
        }
        Ok(Opened::Reader(Self {
            inner,
            stream: Some(stream),
            left,
        }))
    }
}

impl<R: Read> Read for AesReader<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let Some(stream) = &mut self.stream else {
            return Ok(0);
        };
        if buffer.is_empty() {
            return Ok(0);
        }
        if self.left == 0 {
            let mut stored = [0; MAC];
            self.inner.read_exact(&mut stored)?;
            let matches = self.stream.take().is_some_and(|s| s.finish() == stored);
            return if matches {
                Ok(0)
            } else {
                Err(io::ErrorKind::InvalidData.into())
            };
        }
        let most = buffer
            .len()
            .min(usize::try_from(self.left).unwrap_or(usize::MAX));
        let n = self.inner.read(&mut buffer[..most])?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        stream.mac.update(&buffer[..n]);
        stream.apply(&mut buffer[..n]);
        self.left -= n as u64;
        Ok(n)
    }
}

/// The encryption of the first ZIP tools. It is broken, so boomzip only opens it.
pub(crate) struct OldReader<R> {
    inner: R,
    keys: [u32; 3],
}

const OLD_HEADER: usize = 12;

fn crc_step(crc: u32, byte: u8) -> u32 {
    const TABLE: [u32; 256] = {
        let mut table = [0; 256];
        let mut i = 0;
        while i < 256 {
            let mut value = i as u32;
            let mut bit = 0;
            while bit < 8 {
                value = if value & 1 == 1 {
                    value >> 1 ^ 0xedb8_8320
                } else {
                    value >> 1
                };
                bit += 1;
            }
            table[i] = value;
            i += 1;
        }
        table
    };
    TABLE[usize::from(crc as u8 ^ byte)] ^ crc >> 8
}

impl<R: Read> OldReader<R> {
    /// `check` is the byte that tells a wrong password early, in 255 of 256 cases.
    pub(crate) fn open(
        inner: R,
        password: &Password,
        check: Option<u8>,
    ) -> io::Result<Opened<Self>> {
        let mut reader = Self {
            inner,
            keys: [0x1234_5678, 0x2345_6789, 0x3456_7890],
        };
        for &byte in password.0.as_bytes() {
            reader.update(byte);
        }
        let mut header = [0; OLD_HEADER];
        reader.inner.read_exact(&mut header)?;
        reader.decrypt(&mut header);
        if check.is_some_and(|check| header[OLD_HEADER - 1] != check) {
            return Ok(Opened::WrongPassword);
        }
        Ok(Opened::Reader(reader))
    }

    fn update(&mut self, byte: u8) {
        let [a, b, c] = &mut self.keys;
        *a = crc_step(*a, byte);
        *b = b
            .wrapping_add(*a & 0xff)
            .wrapping_mul(134_775_813)
            .wrapping_add(1);
        *c = crc_step(*c, (*b >> 24) as u8);
    }

    fn decrypt(&mut self, data: &mut [u8]) {
        for byte in data {
            let key = self.keys[2] | 2;
            *byte ^= (key.wrapping_mul(key ^ 1) >> 8) as u8;
            self.update(*byte);
        }
    }
}

impl<R: Read> Read for OldReader<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buffer)?;
        self.decrypt(&mut buffer[..n]);
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aes_comes_back_and_notices_changes() {
        let password = Password::new("pässword");
        for length in [0, 1, 15, 16, 17, 1023, 1024, 1025, 5000] {
            let plain: Vec<u8> = (0..length).map(|i| (i % 251) as u8).collect();
            let (mut locker, mut stored) = Locker::new(&password).unwrap();
            let mut data = plain.clone();
            // In pieces, as large files are.
            let (a, b) = data.split_at_mut(length / 3);
            locker.lock(a);
            locker.lock(b);
            stored.extend(&data);
            stored.extend(locker.finish());

            let open = |stored: &[u8], password: &Password| {
                let length = stored.len() as u64;
                match AesReader::open(stored, length, Strength::Aes256, password).unwrap() {
                    Opened::WrongPassword => None,
                    Opened::Reader(mut reader) => {
                        let mut out = Vec::new();
                        Some(reader.read_to_end(&mut out).map(|_| out))
                    }
                }
            };
            assert_eq!(open(&stored, &password).unwrap().unwrap(), plain);
            for at in [18, stored.len() - 1] {
                let mut damaged = stored.clone();
                damaged[at] ^= 1;
                assert!(open(&damaged, &password).unwrap().is_err());
            }
            // One in 65,536 wrong passwords passes the first check, but not the last.
            let wrong = open(&stored, &Password::new("other"));
            assert!(wrong.is_none_or(|r| r.is_err()));
        }
    }

    #[test]
    fn passwords_are_not_shown() {
        assert!(!format!("{:?}", Password::new("secret")).contains("secret"));
    }
}
