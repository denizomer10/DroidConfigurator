//! Partition Information Table (PIT).
//!
//! ```text
//! header (28 bytes)
//!   0x00 u32 magic = 0x12349876
//!   0x04 u32 entry count
//!   0x08 [8] "COM_TAR2"
//!   0x10 [8] CPU/bootloader id (e.g. "SM8550")
//!   0x18 u16 logical unit count (UFS)
//!   0x1a u16 reserved
//! entry (132 bytes)
//!   0x00 u32 binary type      (0 = AP, 1 = CP)
//!   0x04 u32 device type      (0 OneNAND, 1 File/FAT, 2 MMC, 6/7 …, 8 UFS)
//!   0x08 u32 identifier       (partition id sent in 0x66/3)
//!   0x0c u32 attributes
//!   0x10 u32 update attributes
//!   0x14 u32 block size / offset
//!   0x18 u32 block count
//!   0x1c u32 file offset
//!   0x20 u32 file size
//!   0x24 [32] partition name
//!   0x44 [32] flash file name  ("boot.img", "sboot.bin", …)
//!   0x64 [32] FOTA file name
//! ```

use crate::error::{OdinError, Result};

pub const PIT_MAGIC: u32 = 0x1234_9876;
pub const HEADER_SIZE: usize = 28;
pub const ENTRY_SIZE: usize = 132;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PitEntry {
    pub binary_type: u32,
    pub device_type: u32,
    pub identifier: u32,
    pub attributes: u32,
    pub update_attributes: u32,
    pub block_size_or_offset: u32,
    pub block_count: u32,
    pub file_offset: u32,
    pub file_size: u32,
    pub partition_name: String,
    pub flash_filename: String,
    pub fota_filename: String,
}

impl PitEntry {
    /// Partition size in bytes. UFS PITs count 4 KiB blocks, eMMC/NAND 512 B
    /// (verified on SM-A505F: BOOT = 14080 blocks = 55 MiB = boot.img).
    pub fn size_bytes(&self) -> u64 {
        let unit = if self.device_type == 8 { 4096 } else { 512 };
        self.block_count as u64 * unit
    }
}

/// Partitions that must never be zero-filled: the boot chain (wiping it kills
/// Download mode itself → hard brick) and per-device data that no firmware
/// contains (IMEI / radio calibration in EFS).
pub const PROTECTED_PARTITIONS: &[&str] = &[
    "BOOTLOADER", "BOOTLOADER2", "ECT", "ACPM", "UL_KEYS", "DDI", "CM", "PIT", "MD5HDR",
    "EFS", "SEC_EFS", "CPEFS", "UH", "UHCFG", "KEYSTORAGE", "STEADY", "PARAM", "UP_PARAM",
    "BOTA0", "BOTA1", "BOTA2", "BOTA3", "NAD_FW", "NAD_REFER",
    // OEM-unlock / FRP flag and key material: zeroing them re-locks the bootloader
    "PERSISTENT", "KEYREFUGE", "KEYDATA",
];

/// Leftovers of custom ROMs / recoveries that a stock flash never touches.
/// Leftover-state partitions zeroed by "deep clean". Entries the device's PIT
/// gives no file name are skipped at flash time (the bootloader refuses them).
pub const DEEP_CLEAN_PARTITIONS: &[&str] = &["MISC", "DQMDBG"];

pub fn is_protected(name: &str) -> bool {
    PROTECTED_PARTITIONS.iter().any(|p| p.eq_ignore_ascii_case(name))
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Pit {
    pub com_tar2: String,
    pub cpu_bl_id: String,
    pub lu_count: u16,
    pub entries: Vec<PitEntry>,
}

fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

fn str_at(b: &[u8], o: usize, len: usize) -> String {
    let s = &b[o..o + len];
    let end = s.iter().position(|&c| c == 0).unwrap_or(len);
    String::from_utf8_lossy(&s[..end]).into_owned()
}

fn put_str(b: &mut [u8], o: usize, len: usize, s: &str) {
    let n = s.len().min(len);
    b[o..o + n].copy_from_slice(&s.as_bytes()[..n]);
}

impl Pit {
    pub fn parse(data: &[u8]) -> Result<Self> {
        if data.len() < HEADER_SIZE {
            return Err(OdinError::Pit(format!("too short ({} bytes)", data.len())));
        }
        let magic = u32_at(data, 0);
        if magic != PIT_MAGIC {
            return Err(OdinError::Pit(format!("bad magic {magic:#010x}")));
        }
        let count = u32_at(data, 4) as usize;
        let need = HEADER_SIZE + count * ENTRY_SIZE;
        if data.len() < need || count > 512 {
            return Err(OdinError::Pit(format!("{count} entries need {need} bytes, have {}", data.len())));
        }
        let entries = (0..count)
            .map(|i| {
                let e = &data[HEADER_SIZE + i * ENTRY_SIZE..][..ENTRY_SIZE];
                PitEntry {
                    binary_type: u32_at(e, 0x00),
                    device_type: u32_at(e, 0x04),
                    identifier: u32_at(e, 0x08),
                    attributes: u32_at(e, 0x0c),
                    update_attributes: u32_at(e, 0x10),
                    block_size_or_offset: u32_at(e, 0x14),
                    block_count: u32_at(e, 0x18),
                    file_offset: u32_at(e, 0x1c),
                    file_size: u32_at(e, 0x20),
                    partition_name: str_at(e, 0x24, 32),
                    flash_filename: str_at(e, 0x44, 32),
                    fota_filename: str_at(e, 0x64, 32),
                }
            })
            .collect();
        Ok(Self {
            com_tar2: str_at(data, 0x08, 8),
            cpu_bl_id: str_at(data, 0x10, 8),
            lu_count: u16::from_le_bytes([data[0x18], data[0x19]]),
            entries,
        })
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut b = vec![0u8; HEADER_SIZE + self.entries.len() * ENTRY_SIZE];
        b[0..4].copy_from_slice(&PIT_MAGIC.to_le_bytes());
        b[4..8].copy_from_slice(&(self.entries.len() as u32).to_le_bytes());
        put_str(&mut b, 0x08, 8, &self.com_tar2);
        put_str(&mut b, 0x10, 8, &self.cpu_bl_id);
        b[0x18..0x1a].copy_from_slice(&self.lu_count.to_le_bytes());
        for (i, e) in self.entries.iter().enumerate() {
            let o = HEADER_SIZE + i * ENTRY_SIZE;
            let s = &mut b[o..o + ENTRY_SIZE];
            for (off, v) in [
                (0x00, e.binary_type),
                (0x04, e.device_type),
                (0x08, e.identifier),
                (0x0c, e.attributes),
                (0x10, e.update_attributes),
                (0x14, e.block_size_or_offset),
                (0x18, e.block_count),
                (0x1c, e.file_offset),
                (0x20, e.file_size),
            ] {
                s[off..off + 4].copy_from_slice(&v.to_le_bytes());
            }
            put_str(s, 0x24, 32, &e.partition_name);
            put_str(s, 0x44, 32, &e.flash_filename);
            put_str(s, 0x64, 32, &e.fota_filename);
        }
        b
    }

    /// Find the partition a firmware file is written to. Matching follows Odin:
    /// compare the PIT flash file name with the tar entry's base name, with a
    /// trailing `.lz4` removed, case-insensitively.
    pub fn find_by_filename(&self, tar_entry_name: &str) -> Option<&PitEntry> {
        let base = tar_entry_name.rsplit('/').next().unwrap_or(tar_entry_name);
        let base = base.strip_suffix(".lz4").unwrap_or(base);
        self.entries
            .iter()
            .find(|e| !e.flash_filename.is_empty() && e.flash_filename.eq_ignore_ascii_case(base))
    }

    pub fn find_by_name(&self, partition: &str) -> Option<&PitEntry> {
        self.entries.iter().find(|e| e.partition_name.eq_ignore_ascii_case(partition))
    }
}

#[cfg(test)]
pub(crate) fn sample_pit() -> Pit {
    let e = |id: u32, name: &str, file: &str, dev: u32| PitEntry {
        binary_type: 0,
        device_type: dev,
        identifier: id,
        attributes: 5,
        block_size_or_offset: 0x2000,
        block_count: 0x4000,
        partition_name: name.into(),
        flash_filename: file.into(),
        ..Default::default()
    };
    Pit {
        com_tar2: "COM_TAR2".into(),
        cpu_bl_id: "SM8550".into(),
        lu_count: 6,
        entries: vec![
            e(80, "BOTA0", "sboot.bin", 8),
            e(20, "BOOT", "boot.img", 8),
            e(21, "RECOVERY", "recovery.img", 8),
            e(40, "SUPER", "super.img", 8),
            e(9, "PIT", "", 8),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_lookup() {
        let pit = sample_pit();
        let bytes = pit.to_bytes();
        assert_eq!(bytes.len(), HEADER_SIZE + 5 * ENTRY_SIZE);
        let back = Pit::parse(&bytes).unwrap();
        assert_eq!(back, pit);
        assert_eq!(back.find_by_filename("boot.img.lz4").unwrap().identifier, 20);
        assert_eq!(back.find_by_filename("meta-data/BOOT.IMG").unwrap().identifier, 20);
        assert!(back.find_by_filename("fota.zip").is_none());
        assert_eq!(back.find_by_name("super").unwrap().identifier, 40);
    }

    #[test]
    fn rejects_garbage() {
        assert!(Pit::parse(&[0u8; 64]).is_err());
    }
}
