//! Wire format of the Odin ("LOKE") download protocol.
//!
//! Recovered from Odin3 v3.14.4 (`Odin3_v3.14.4.exe`, request routine at
//! VA `0x4324d0`). All integers are little-endian `i32`.
//!
//! ```text
//! host → device  "ODIN"                       (4 bytes, raw)
//! device → host  "LOKE"                       (4 bytes, raw)
//!
//! request  (1024 bytes, zero filled)
//!   0x000  i32  request kind      (RQT_*)
//!   0x004  i32  sub command
//!   0x008  i32  params[9]
//!   0x02C  u8   string A [128]    (optional)
//!   0x0AC  u8   string B [32]     (optional)
//!
//! response (8 bytes)
//!   0x0    i32  echoed kind, or -1 (0xFFFFFFFF) on failure
//!   0x4    i32  value / error code
//! ```

pub const HANDSHAKE_REQUEST: &[u8; 4] = b"ODIN";
pub const HANDSHAKE_REPLY: &[u8; 4] = b"LOKE";

pub const REQUEST_SIZE: usize = 1024;
pub const RESPONSE_SIZE: usize = 8;
pub const MAX_PARAMS: usize = 9;
const STRING_A_OFFSET: usize = 0x2c;
const STRING_A_LEN: usize = 128;
const STRING_B_OFFSET: usize = 0xac;
const STRING_B_LEN: usize = 32;

/// Chunk size the device uses when *it* sends bulk data (PIT dump, device info).
pub const DEVICE_CHUNK: usize = 500;
/// `0x66/2` announces sequence lengths rounded up to this.
pub const SEQUENCE_ALIGN: u32 = 128 * 1024;
/// Default transfer part size (Odin: 1 MiB unless configured ≥ 128 KiB).
pub const DEFAULT_PART_SIZE: u32 = 1024 * 1024;
/// Protocol version Odin 3.14.4 announces in `BEGIN_SESSION`.
pub const HOST_PROTOCOL_VERSION: i32 = 5;

/// Request kinds (`RQT_*`).
pub mod kind {
    pub const SESSION: i32 = 0x64;
    pub const PIT: i32 = 0x65;
    pub const FILE: i32 = 0x66;
    pub const CLOSE: i32 = 0x67;
    pub const DEVICE_INFO: i32 = 0x69;
}

pub mod session {
    /// param: host protocol version. reply: `version << 16 | flags`.
    pub const BEGIN: i32 = 0x00;
    pub const DEVICE_TYPE: i32 = 0x01;
    /// params: total bytes low, high.
    pub const TOTAL_BYTES: i32 = 0x02;
    /// "Send lock information.." – param: lock flag.
    pub const LOCK_INFO: i32 = 0x03;
    /// param: part size in bytes (protocol ≥ 2).
    pub const PART_SIZE: i32 = 0x05;
    /// NAND erase / factory reset of user data.
    pub const ERASE: i32 = 0x07;
    /// Sent by Odin right before closing on some flows.
    pub const PRE_CLOSE: i32 = 0x0a;
}

pub mod pit {
    pub const FLASH: i32 = 0x00;
    pub const DUMP: i32 = 0x01;
    pub const PART: i32 = 0x02;
    pub const END: i32 = 0x03;
}

pub mod file {
    pub const FLASH: i32 = 0x00;
    pub const PART: i32 = 0x02;
    pub const END: i32 = 0x03;
    /// LZ4-compressed variants (device advertises flag `0x8000`, protocol ≥ 3).
    pub const FLASH_COMPRESSED: i32 = 0x05;
    pub const PART_COMPRESSED: i32 = 0x06;
    pub const END_COMPRESSED: i32 = 0x07;
}

pub mod close {
    pub const END_SESSION: i32 = 0x00;
    pub const REBOOT: i32 = 0x01;
    /// "send REBOOT_ODIN command" – reboot back into download mode.
    pub const REBOOT_TO_DOWNLOAD: i32 = 0x02;
}

pub mod device_info {
    pub const BEGIN: i32 = 0x00;
    pub const PART: i32 = 0x01;
    pub const END: i32 = 0x02;
}

/// Reply flag: device accepts LZ4-compressed file transfers.
pub const FLAG_COMPRESSED_DOWNLOAD: i32 = 0x8000;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Request {
    pub kind: i32,
    pub sub: i32,
    pub params: Vec<i32>,
    pub string_a: Option<String>,
    pub string_b: Option<String>,
}

impl Request {
    pub fn new(kind: i32, sub: i32) -> Self {
        Self { kind, sub, ..Default::default() }
    }

    pub fn with_params(kind: i32, sub: i32, params: &[i32]) -> Self {
        assert!(params.len() <= MAX_PARAMS, "too many params");
        Self { kind, sub, params: params.to_vec(), ..Default::default() }
    }

    pub fn encode(&self) -> [u8; REQUEST_SIZE] {
        let mut b = [0u8; REQUEST_SIZE];
        b[0..4].copy_from_slice(&self.kind.to_le_bytes());
        b[4..8].copy_from_slice(&self.sub.to_le_bytes());
        for (i, p) in self.params.iter().take(MAX_PARAMS).enumerate() {
            let o = 8 + i * 4;
            b[o..o + 4].copy_from_slice(&p.to_le_bytes());
        }
        let mut put = |s: &Option<String>, off: usize, len: usize| {
            if let Some(s) = s {
                let bytes = s.as_bytes();
                let n = bytes.len().min(len - 1);
                b[off..off + n].copy_from_slice(&bytes[..n]);
            }
        };
        put(&self.string_a, STRING_A_OFFSET, STRING_A_LEN);
        put(&self.string_b, STRING_B_OFFSET, STRING_B_LEN);
        b
    }

    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() < REQUEST_SIZE {
            return None;
        }
        let rd = |o: usize| i32::from_le_bytes(b[o..o + 4].try_into().unwrap());
        let cstr = |off: usize, len: usize| {
            let s = &b[off..off + len];
            let end = s.iter().position(|&c| c == 0).unwrap_or(len);
            (end > 0).then(|| String::from_utf8_lossy(&s[..end]).into_owned())
        };
        let mut params: Vec<i32> = (0..MAX_PARAMS).map(|i| rd(8 + i * 4)).collect();
        while params.last() == Some(&0) {
            params.pop();
        }
        Some(Self {
            kind: rd(0),
            sub: rd(4),
            params,
            string_a: cstr(STRING_A_OFFSET, STRING_A_LEN),
            string_b: cstr(STRING_B_OFFSET, STRING_B_LEN),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Response {
    pub id: i32,
    pub value: i32,
}

impl Response {
    pub const FAIL_ID: i32 = -1;

    pub fn encode(&self) -> [u8; RESPONSE_SIZE] {
        let mut b = [0u8; RESPONSE_SIZE];
        b[0..4].copy_from_slice(&self.id.to_le_bytes());
        b[4..8].copy_from_slice(&self.value.to_le_bytes());
        b
    }

    pub fn decode(b: &[u8]) -> Option<Self> {
        (b.len() >= RESPONSE_SIZE).then(|| Self {
            id: i32::from_le_bytes(b[0..4].try_into().unwrap()),
            value: i32::from_le_bytes(b[4..8].try_into().unwrap()),
        })
    }

    pub fn is_fail(&self) -> bool {
        self.id == Self::FAIL_ID
    }
}

/// `0x66/2` sequence length: rounded up to [`SEQUENCE_ALIGN`] (Odin: `((n-1) >> 17) + 1) << 17`).
pub fn aligned_sequence_len(bytes: u32) -> u32 {
    if bytes == 0 {
        return 0;
    }
    (((bytes - 1) >> 17) + 1) << 17
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_roundtrip() {
        let mut r = Request::with_params(kind::FILE, file::END, &[0, 1234, 0, 2, 7, 1]);
        r.string_a = Some("boot.img".into());
        let enc = r.encode();
        assert_eq!(&enc[0..8], &[0x66, 0, 0, 0, 3, 0, 0, 0]);
        assert_eq!(&enc[0x2c..0x2c + 8], b"boot.img");
        assert_eq!(Request::decode(&enc).unwrap(), r);
    }

    #[test]
    fn sequence_alignment() {
        assert_eq!(aligned_sequence_len(1), 0x20000);
        assert_eq!(aligned_sequence_len(0x20000), 0x20000);
        assert_eq!(aligned_sequence_len(0x20001), 0x40000);
        assert_eq!(aligned_sequence_len(30 << 20), 30 << 20);
    }
}
