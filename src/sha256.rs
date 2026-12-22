//! Pure-Rust FIPS 180-4 SHA-256 implementation with bounded streaming reads.
//!
//! Used to bind peer executable contents in `approved-clients.json` v2 without
//! pulling external cryptography crates into `ruvi-mcp`.

use std::fmt::Write as _;
use std::io::{self, Read};

/// SHA-256 block size in bytes (512 bits).
const BLOCK_LEN: usize = 64;
/// SHA-256 digest size in bytes (256 bits).
pub const DIGEST_LEN: usize = 32;
/// Length of a lowercase hex-encoded SHA-256 digest in ASCII characters.
pub const DIGEST_HEX_LEN: usize = DIGEST_LEN * 2;
/// Streaming read buffer size used by [`hash_reader_bounded`].
const STREAM_BUF_LEN: usize = 16 * 1024;
/// Byte length reserved for the 64-bit big-endian bit length in SHA-256 padding.
const LENGTH_FIELD_LEN: usize = 8;
/// Padding threshold within a 64-byte block before appending the 8-byte length.
const PAD_THRESHOLD: usize = BLOCK_LEN - LENGTH_FIELD_LEN;
/// First SHA-256 padding byte (`0x80`).
const PAD_MARKER: u8 = 0x80;
/// Number of message schedule words in one SHA-256 compression round.
const SCHEDULE_LEN: usize = 64;

/// Initial hash values `H^(0)` from FIPS 180-4 §5.3.3.
const INITIAL_STATE: [u32; 8] = [
    0x6a09_e667,
    0xbb67_ae85,
    0x3c6e_f372,
    0xa54f_f53a,
    0x510e_527f,
    0x9b05_688c,
    0x1f83_d9ab,
    0x5be0_cd19,
];

/// Round constants `K_0..K_63` from FIPS 180-4 §4.2.2.
const ROUND_CONSTANTS: [u32; SCHEDULE_LEN] = [
    0x428a_2f98,
    0x7137_4491,
    0xb5c0_fbcf,
    0xe9b5_dba5,
    0x3956_c25b,
    0x59f1_11f1,
    0x923f_82a4,
    0xab1c_5ed5,
    0xd807_aa98,
    0x1283_5b01,
    0x2431_85be,
    0x550c_7dc3,
    0x72be_5d74,
    0x80de_b1fe,
    0x9bdc_06a7,
    0xc19b_f174,
    0xe49b_69c1,
    0xefbe_4786,
    0x0fc1_9dc6,
    0x240c_a1cc,
    0x2de9_2c6f,
    0x4a74_84aa,
    0x5cb0_a9dc,
    0x76f9_88da,
    0x983e_5152,
    0xa831_c66d,
    0xb003_27c8,
    0xbf59_7fc7,
    0xc6e0_0bf3,
    0xd5a7_9147,
    0x06ca_6351,
    0x1429_2967,
    0x27b7_0a85,
    0x2e1b_2138,
    0x4d2c_6dfc,
    0x5338_0d13,
    0x650a_7354,
    0x766a_0abb,
    0x81c2_c92e,
    0x9272_2c85,
    0xa2bf_e8a1,
    0xa81a_664b,
    0xc24b_8b70,
    0xc76c_51a3,
    0xd192_e819,
    0xd699_0624,
    0xf40e_3585,
    0x106a_a070,
    0x19a4_c116,
    0x1e37_6c08,
    0x2748_774c,
    0x34b0_bcb5,
    0x391c_0cb3,
    0x4ed8_aa4a,
    0x5b9c_ca4f,
    0x682e_6ff3,
    0x748f_82ee,
    0x78a5_636f,
    0x84c8_7814,
    0x8cc7_0208,
    0x90be_fffa,
    0xa450_6ceb,
    0xbef9_a3f7,
    0xc671_78f2,
];

/// Streaming FIPS 180-4 SHA-256 hasher.
#[derive(Clone, Debug)]
pub struct Sha256 {
    state: [u32; 8],
    buffer: [u8; BLOCK_LEN],
    buffer_len: usize,
    total_bytes: u64,
}

impl Sha256 {
    /// Creates a new SHA-256 hasher initialized to the FIPS 180-4 IV.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            state: INITIAL_STATE,
            buffer: [0; BLOCK_LEN],
            buffer_len: 0,
            total_bytes: 0,
        }
    }

    /// Feeds `data` into the hasher.
    pub fn update(&mut self, mut data: &[u8]) {
        self.total_bytes = self.total_bytes.wrapping_add(data.len() as u64);
        if self.buffer_len > 0 {
            let take = (BLOCK_LEN - self.buffer_len).min(data.len());
            self.buffer[self.buffer_len..self.buffer_len + take].copy_from_slice(&data[..take]);
            self.buffer_len += take;
            data = &data[take..];
            if self.buffer_len == BLOCK_LEN {
                let block = self.buffer;
                compress(&mut self.state, &block);
                self.buffer_len = 0;
            }
        }
        let (blocks, rem) = data.as_chunks::<BLOCK_LEN>();
        for block in blocks {
            compress(&mut self.state, block);
        }
        if !rem.is_empty() {
            self.buffer[..rem.len()].copy_from_slice(rem);
            self.buffer_len = rem.len();
        }
    }

    /// Consumes the hasher and returns the 32-byte digest.
    #[must_use]
    pub fn finalize(mut self) -> [u8; DIGEST_LEN] {
        let bit_len = self.total_bytes.wrapping_mul(8);
        self.buffer[self.buffer_len] = PAD_MARKER;
        self.buffer_len += 1;
        if self.buffer_len > PAD_THRESHOLD {
            self.buffer[self.buffer_len..BLOCK_LEN].fill(0);
            let block = self.buffer;
            compress(&mut self.state, &block);
            self.buffer_len = 0;
        }
        self.buffer[self.buffer_len..PAD_THRESHOLD].fill(0);
        self.buffer[PAD_THRESHOLD..BLOCK_LEN].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buffer;
        compress(&mut self.state, &block);

        let mut digest = [0u8; DIGEST_LEN];
        let (words, _) = digest.as_chunks_mut::<4>();
        for (chunk, word) in words.iter_mut().zip(self.state) {
            *chunk = word.to_be_bytes();
        }
        digest
    }

    /// Consumes the hasher and returns the digest as 64 lowercase hex chars.
    #[must_use]
    pub fn finalize_hex(self) -> String {
        encode_hex(&self.finalize())
    }
}

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

/// Computes the lowercase hex SHA-256 digest of `data`.
#[cfg(test)]
#[must_use]
pub fn digest_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher.finalize_hex()
}

/// Hashes `reader` in bounded chunks, returning an error if the stream exceeds
/// `max_bytes`.
pub fn hash_reader_bounded<R: Read>(reader: &mut R, max_bytes: u64) -> io::Result<String> {
    let mut hasher = Sha256::new();
    let mut buf = [0u8; STREAM_BUF_LEN];
    let mut seen: u64 = 0;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        seen = seen
            .checked_add(n as u64)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "input length overflow"))?;
        if seen > max_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "executable exceeds maximum hashable size",
            ));
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize_hex())
}

/// Validates that `hex` is a 64-character lowercase hexadecimal SHA-256 digest.
#[must_use]
pub fn is_valid_hex_digest(hex: &str) -> bool {
    hex.len() == DIGEST_HEX_LEN && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn encode_hex(digest: &[u8; DIGEST_LEN]) -> String {
    let mut out = String::with_capacity(DIGEST_HEX_LEN);
    for byte in digest {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn compress(state: &mut [u32; 8], block: &[u8; BLOCK_LEN]) {
    let mut schedule = [0u32; SCHEDULE_LEN];
    let (words, _) = block.as_chunks::<4>();
    for (slot, &bytes) in schedule[..16].iter_mut().zip(words) {
        *slot = u32::from_be_bytes(bytes);
    }
    for i in 16..SCHEDULE_LEN {
        let sigma0 = schedule[i - 15].rotate_right(7)
            ^ schedule[i - 15].rotate_right(18)
            ^ (schedule[i - 15] >> 3);
        let sigma1 = schedule[i - 2].rotate_right(17)
            ^ schedule[i - 2].rotate_right(19)
            ^ (schedule[i - 2] >> 10);
        schedule[i] = schedule[i - 16]
            .wrapping_add(sigma0)
            .wrapping_add(schedule[i - 7])
            .wrapping_add(sigma1);
    }

    let [
        mut h0,
        mut h1,
        mut h2,
        mut h3,
        mut h4,
        mut h5,
        mut h6,
        mut h7,
    ] = *state;
    for i in 0..SCHEDULE_LEN {
        let sigma1 = h4.rotate_right(6) ^ h4.rotate_right(11) ^ h4.rotate_right(25);
        let ch = (h4 & h5) ^ ((!h4) & h6);
        let temp1 = h7
            .wrapping_add(sigma1)
            .wrapping_add(ch)
            .wrapping_add(ROUND_CONSTANTS[i])
            .wrapping_add(schedule[i]);
        let sigma0 = h0.rotate_right(2) ^ h0.rotate_right(13) ^ h0.rotate_right(22);
        let maj = (h0 & h1) ^ (h0 & h2) ^ (h1 & h2);
        let temp2 = sigma0.wrapping_add(maj);

        h7 = h6;
        h6 = h5;
        h5 = h4;
        h4 = h3.wrapping_add(temp1);
        h3 = h2;
        h2 = h1;
        h1 = h0;
        h0 = temp1.wrapping_add(temp2);
    }

    for (dst, add) in state.iter_mut().zip([h0, h1, h2, h3, h4, h5, h6, h7]) {
        *dst = dst.wrapping_add(add);
    }
}

#[cfg(test)]
#[path = "sha256_tests.rs"]
mod tests;
