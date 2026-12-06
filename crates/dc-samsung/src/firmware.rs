//! Samsung firmware packages.
//!
//! * `BL_*.tar.md5`, `AP_*.tar.md5`, `CP_*.tar.md5`, `CSC_*.tar.md5`,
//!   `HOME_CSC_*.tar.md5`, `USERDATA_*.tar.md5` – a POSIX tar followed by one
//!   line `"<md5-hex>  <file name>\n"`; the MD5 covers the tar bytes only.
//! * Entries may be LZ4 frames (`boot.img.lz4`); they are decompressed on the
//!   fly while streaming to the phone.
//! * A `.zip` (as downloaded from firmware sites) holding those tars – the
//!   "single file / automatic" mode – or a folder containing them.

use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use dc_core::CancelToken;
use md5::{Digest, Md5};

use crate::error::{OdinError, Result};

/// Odin's file slots (button rows in the UI).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Slot {
    Bl,
    Ap,
    Cp,
    Csc,
    HomeCsc,
    Userdata,
}

impl Slot {
    pub const ALL: [Slot; 6] = [Slot::Bl, Slot::Ap, Slot::Cp, Slot::Csc, Slot::HomeCsc, Slot::Userdata];

    pub fn label(self) -> &'static str {
        match self {
            Slot::Bl => "BL",
            Slot::Ap => "AP",
            Slot::Cp => "CP",
            Slot::Csc => "CSC",
            Slot::HomeCsc => "HOME_CSC",
            Slot::Userdata => "USERDATA",
        }
    }

    /// Guess the slot from a Samsung file name (`AP_S918BXXU3BWK5_...tar.md5`).
    pub fn from_filename(name: &str) -> Option<Slot> {
        let n = name.rsplit(['/', '\\']).next().unwrap_or(name).to_ascii_uppercase();
        if !(n.ends_with(".TAR") || n.ends_with(".TAR.MD5") || n.ends_with(".MD5")) {
            return None;
        }
        // HOME_CSC must be checked before CSC.
        [
            ("HOME_CSC", Slot::HomeCsc),
            ("USERDATA", Slot::Userdata),
            ("BL_", Slot::Bl),
            ("AP_", Slot::Ap),
            ("CP_", Slot::Cp),
            ("CSC_", Slot::Csc),
        ]
        .into_iter()
        .find(|(p, _)| n.starts_with(p))
        .map(|(_, s)| s)
    }
}

/// One entry inside a tar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TarEntry {
    pub name: String,
    /// Offset of the entry data inside the tar file.
    pub data_offset: u64,
    /// Stored (possibly compressed) size.
    pub stored_size: u64,
    pub lz4: bool,
    /// Size after decompression – what gets written to the partition.
    pub raw_size: u64,
}

impl TarEntry {
    pub fn is_pit(&self) -> bool {
        self.name.to_ascii_lowercase().ends_with(".pit")
    }

    /// Base name with `.lz4` removed, e.g. `boot.img`.
    pub fn flash_name(&self) -> &str {
        let base = self.name.rsplit('/').next().unwrap_or(&self.name);
        base.strip_suffix(".lz4").unwrap_or(base)
    }
}

#[derive(Debug, Clone)]
pub struct TarFile {
    pub path: PathBuf,
    pub slot: Option<Slot>,
    /// Bytes covered by the MD5 (whole file when there is no trailer).
    pub tar_len: u64,
    pub expected_md5: Option<String>,
    pub entries: Vec<TarEntry>,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Read the `"<32 hex>  <name>\n"` trailer of a `.tar.md5`, if present.
fn read_md5_trailer(f: &mut File, len: u64) -> io::Result<Option<(String, u64)>> {
    let tail_len = len.min(512);
    f.seek(SeekFrom::Start(len - tail_len))?;
    let mut tail = vec![0u8; tail_len as usize];
    f.read_exact(&mut tail)?;
    let body = tail.strip_suffix(b"\n").unwrap_or(&tail);
    let start = body.iter().rposition(|&b| b == b'\n' || b == 0).map_or(0, |i| i + 1);
    let line = &body[start..];
    if line.len() < 34 || !line[..32].iter().all(u8::is_ascii_hexdigit) || line[32] != b' ' {
        return Ok(None);
    }
    let md5 = String::from_utf8_lossy(&line[..32]).to_ascii_lowercase();
    let tar_len = len - tail_len + start as u64;
    Ok(Some((md5, tar_len)))
}

/// Content size from an LZ4 frame header, if the producer stored it.
fn lz4_content_size(header: &[u8]) -> Option<u64> {
    if header.len() < 14 || header[0..4] != [0x04, 0x22, 0x4d, 0x18] {
        return None;
    }
    let flg = header[4];
    (flg & 0x08 != 0).then(|| u64::from_le_bytes(header[6..14].try_into().unwrap()))
}

impl TarFile {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let mut f = File::open(&path)?;
        let len = f.metadata()?.len();
        let (expected_md5, tar_len) = match read_md5_trailer(&mut f, len)? {
            Some((m, l)) => (Some(m), l),
            None => (None, len),
        };
        f.seek(SeekFrom::Start(0))?;

        let mut entries = Vec::new();
        {
            let mut ar = tar::Archive::new(BufReader::new(&mut f));
            for e in ar.entries_with_seek()? {
                let e = e?;
                if !e.header().entry_type().is_file() {
                    continue;
                }
                entries.push(TarEntry {
                    name: e.path()?.to_string_lossy().into_owned(),
                    data_offset: e.raw_file_position(),
                    stored_size: e.size(),
                    lz4: false,
                    raw_size: e.size(),
                });
            }
        }
        for e in entries.iter_mut().filter(|e| e.name.ends_with(".lz4")) {
            e.lz4 = true;
            f.seek(SeekFrom::Start(e.data_offset))?;
            let mut hdr = [0u8; 14];
            let n = f.read(&mut hdr)?;
            e.raw_size = match lz4_content_size(&hdr[..n]) {
                Some(s) => s,
                None => {
                    // No stored size → count by decompressing once.
                    f.seek(SeekFrom::Start(e.data_offset))?;
                    let mut dec = lz4_flex::frame::FrameDecoder::new(BufReader::new((&mut f).take(e.stored_size)));
                    io::copy(&mut dec, &mut io::sink())
                        .map_err(|err| OdinError::Firmware(format!("{}: invalid LZ4: {err}", e.name)))?
                }
            };
        }

        let slot = Slot::from_filename(&path.to_string_lossy());
        Ok(Self { path, slot, tar_len, expected_md5, entries })
    }

    pub fn file_name(&self) -> String {
        self.path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
    }

    /// Verify the `.md5` trailer. Returns `Ok(false)` when the file has none.
    pub fn verify_md5(&self, cancel: &CancelToken, on_bytes: &mut dyn FnMut(u64)) -> Result<bool> {
        let Some(expected) = &self.expected_md5 else {
            return Ok(false);
        };
        let mut r = BufReader::with_capacity(4 << 20, File::open(&self.path)?.take(self.tar_len));
        let mut h = Md5::new();
        let mut buf = vec![0u8; 4 << 20];
        loop {
            if cancel.is_cancelled() {
                return Err(OdinError::Cancelled);
            }
            let n = r.read(&mut buf)?;
            if n == 0 {
                break;
            }
            h.update(&buf[..n]);
            on_bytes(n as u64);
        }
        let actual = hex(&h.finalize());
        if &actual != expected {
            return Err(OdinError::Md5Mismatch { file: self.file_name(), expected: expected.clone(), actual });
        }
        Ok(true)
    }

    /// Reader yielding the *raw* (decompressed) bytes of an entry.
    pub fn open_entry(&self, entry: &TarEntry) -> Result<Box<dyn Read + Send>> {
        let mut f = File::open(&self.path)?;
        f.seek(SeekFrom::Start(entry.data_offset))?;
        let limited = BufReader::with_capacity(1 << 20, f.take(entry.stored_size));
        Ok(if entry.lz4 {
            Box::new(lz4_flex::frame::FrameDecoder::new(limited))
        } else {
            Box::new(limited)
        })
    }

    /// Read a small entry fully (used for `.pit`).
    pub fn read_entry(&self, entry: &TarEntry) -> Result<Vec<u8>> {
        let mut v = Vec::with_capacity(entry.raw_size as usize);
        self.open_entry(entry)?.read_to_end(&mut v)?;
        Ok(v)
    }
}

/// The set of tars to flash, one per slot.
#[derive(Debug, Default)]
pub struct FirmwareSet {
    pub files: Vec<TarFile>,
    /// Keeps the extraction directory of a `.zip` alive.
    _extracted: Option<tempfile::TempDir>,
}

impl FirmwareSet {
    pub fn new(files: Vec<TarFile>) -> Self {
        let mut s = Self { files, _extracted: None };
        s.files.sort_by_key(|f| f.slot);
        s
    }

    /// Automatic mode: accept a `.zip`, a folder, or a single tar and assign
    /// slots from file names. When both CSC and HOME_CSC are present, HOME_CSC
    /// (keeps user data) wins unless `prefer_full_csc`.
    pub fn from_package(path: impl AsRef<Path>, prefer_full_csc: bool) -> Result<Self> {
        let path = path.as_ref();
        let mut single = false;
        let (candidates, extracted) = if path.is_dir() {
            (list_dir(path)?, None)
        } else if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip")) {
            let dir = tempfile::Builder::new().prefix("droidconfigurator-").tempdir()?;
            extract_zip(path, dir.path())?;
            (list_dir(dir.path())?, Some(dir))
        } else {
            single = true;
            (vec![path.to_path_buf()], None)
        };

        let mut files: Vec<TarFile> = Vec::new();
        for c in candidates {
            if single || Slot::from_filename(&c.to_string_lossy()).is_some() {
                files.push(TarFile::open(&c)?);
            }
        }
        if files.iter().any(|f| f.slot == Some(Slot::Csc)) && files.iter().any(|f| f.slot == Some(Slot::HomeCsc)) {
            let drop = if prefer_full_csc { Slot::HomeCsc } else { Slot::Csc };
            files.retain(|f| f.slot != Some(drop));
        }
        if files.is_empty() {
            return Err(OdinError::Firmware(format!("no BL/AP/CP/CSC tar files found in {}", path.display())));
        }
        let mut set = Self::new(files);
        set._extracted = extracted;
        Ok(set)
    }

    pub fn total_tar_bytes(&self) -> u64 {
        self.files.iter().map(|f| f.tar_len).sum()
    }

    /// HOME_CSC's `meta-data/download-list.txt`: the only images Odin writes
    /// for a "keep user data" update (it omits e.g. `userdata.img`).
    /// `None` when no such list is present (full flash).
    pub fn download_list(&self) -> Result<Option<std::collections::HashSet<String>>> {
        for f in self.files.iter().filter(|f| f.slot == Some(Slot::HomeCsc)) {
            if let Some(e) = f.entries.iter().find(|e| e.name.ends_with("download-list.txt")) {
                let text = String::from_utf8_lossy(&f.read_entry(e)?).into_owned();
                let set = text.lines().map(|l| l.trim().to_ascii_lowercase()).filter(|l| !l.is_empty()).collect();
                return Ok(Some(set));
            }
        }
        Ok(None)
    }

    /// The `.pit` shipped in the CSC, if any.
    pub fn find_pit(&self) -> Option<(&TarFile, &TarEntry)> {
        self.files.iter().find_map(|f| f.entries.iter().find(|e| e.is_pit()).map(|e| (f, e)))
    }
}

/// Cheap look inside a package without extracting it: `(slot, file name)` for
/// every recognised Samsung tar. Used by the UI right after a file is picked.
pub fn peek_package(path: impl AsRef<Path>) -> Result<Vec<(Slot, String)>> {
    let path = path.as_ref();
    let names: Vec<String> = if path.is_dir() {
        list_dir(path)?.iter().map(|p| p.to_string_lossy().into_owned()).collect()
    } else if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip")) {
        let z = zip::ZipArchive::new(File::open(path)?).map_err(|e| OdinError::Firmware(e.to_string()))?;
        z.file_names().filter_map(|n| n.ok().map(|n| n.into_owned())).collect()
    } else {
        vec![path.to_string_lossy().into_owned()]
    };
    let mut v: Vec<(Slot, String)> = names
        .iter()
        .filter_map(|n| {
            let base = n.rsplit(['/', '\\']).next().unwrap_or(n).to_owned();
            Slot::from_filename(&base).map(|s| (s, base))
        })
        .collect();
    v.sort();
    Ok(v)
}

fn list_dir(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_file())
        .collect();
    // Firmware zips sometimes nest everything in one folder.
    if v.is_empty() {
        for sub in std::fs::read_dir(dir)?.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.is_dir()) {
            v.extend(list_dir(&sub)?);
        }
    }
    v.sort();
    Ok(v)
}

fn extract_zip(zip_path: &Path, out: &Path) -> Result<()> {
    let mut z = zip::ZipArchive::new(File::open(zip_path)?)
        .map_err(|e| OdinError::Firmware(format!("{}: {e}", zip_path.display())))?;
    for i in 0..z.len() {
        let mut e = z.by_index(i).map_err(|e| OdinError::Firmware(e.to_string()))?;
        let Some(rel) = e.enclosed_name() else { continue };
        let name = rel.to_string_lossy();
        if e.is_dir() || Slot::from_filename(&name).is_none() {
            continue;
        }
        let dest = out.join(rel.file_name().unwrap_or_default());
        io::copy(&mut e, &mut File::create(dest)?)?;
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod test_util {
    use std::io::Write;

    use super::*;

    /// Build `<dir>/<name>` as a tar(.md5) holding `entries`.
    pub fn make_tar(dir: &Path, name: &str, entries: &[(&str, Vec<u8>)], with_md5: bool) -> PathBuf {
        let path = dir.join(name);
        let mut b = tar::Builder::new(Vec::new());
        for (n, data) in entries {
            let mut h = tar::Header::new_ustar();
            h.set_size(data.len() as u64);
            h.set_mode(0o644);
            h.set_cksum();
            b.append_data(&mut h, n, data.as_slice()).unwrap();
        }
        let mut bytes = b.into_inner().unwrap();
        if with_md5 {
            let sum = hex(&Md5::digest(&bytes));
            let tar_name = name.strip_suffix(".md5").unwrap_or(name);
            write!(bytes, "{sum}  {tar_name}\n").unwrap();
        }
        std::fs::write(&path, bytes).unwrap();
        path
    }

    pub fn lz4(data: &[u8]) -> Vec<u8> {
        let mut info = lz4_flex::frame::FrameInfo::new();
        info.content_size = Some(data.len() as u64);
        let mut enc = lz4_flex::frame::FrameEncoder::with_frame_info(info, Vec::new());
        enc.write_all(data).unwrap();
        enc.finish().unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::test_util::*;
    use super::*;

    #[test]
    fn slots() {
        assert_eq!(Slot::from_filename("AP_S918BXXU3_CL1234_QB5678_REV00_user_low_ship_MULTI_CERT_meta_OS14.tar.md5"), Some(Slot::Ap));
        assert_eq!(Slot::from_filename("x/HOME_CSC_OXM_S918BOXM3.tar.md5"), Some(Slot::HomeCsc));
        assert_eq!(Slot::from_filename("CSC_OXM_S918BOXM3.tar.md5"), Some(Slot::Csc));
        assert_eq!(Slot::from_filename("BL_S918B.tar"), Some(Slot::Bl));
        assert_eq!(Slot::from_filename("readme.txt"), None);
    }

    #[test]
    fn md5_trailer_lz4_and_corruption() {
        let dir = tempfile::tempdir().unwrap();
        let boot: Vec<u8> = (0..300_000u32).map(|i| (i * 7 % 251) as u8).collect();
        let p = make_tar(dir.path(), "AP_TEST.tar.md5", &[("boot.img.lz4", lz4(&boot)), ("vbmeta.img", vec![1; 4096])], true);
        let t = TarFile::open(&p).unwrap();
        assert_eq!(t.slot, Some(Slot::Ap));
        assert!(t.expected_md5.is_some());
        assert_eq!(t.entries.len(), 2);
        let e = &t.entries[0];
        assert!(e.lz4);
        assert_eq!(e.raw_size, boot.len() as u64);
        assert_eq!(e.flash_name(), "boot.img");
        assert_eq!(t.read_entry(e).unwrap(), boot);
        assert!(t.verify_md5(&CancelToken::new(), &mut |_| {}).unwrap());

        // Flip one byte inside the tar → MD5 must fail.
        let mut bytes = std::fs::read(&p).unwrap();
        bytes[1000] ^= 0xff;
        std::fs::write(&p, bytes).unwrap();
        let t = TarFile::open(&p).unwrap();
        assert!(matches!(t.verify_md5(&CancelToken::new(), &mut |_| {}), Err(OdinError::Md5Mismatch { .. })));
    }

    #[test]
    fn zip_package_prefers_home_csc() {
        let dir = tempfile::tempdir().unwrap();
        let names = ["BL_X.tar.md5", "AP_X.tar.md5", "CP_X.tar.md5", "CSC_X.tar.md5", "HOME_CSC_X.tar.md5"];
        let paths: Vec<_> = names.iter().map(|n| make_tar(dir.path(), n, &[("a.img", vec![0; 10])], true)).collect();
        let zpath = dir.path().join("fw.zip");
        let mut z = zip::ZipWriter::new(File::create(&zpath).unwrap());
        for (n, p) in names.iter().zip(&paths) {
            z.start_file(format!("S918B/{n}"), zip::write::SimpleFileOptions::default()).unwrap();
            io::Write::write_all(&mut z, &std::fs::read(p).unwrap()).unwrap();
        }
        z.finish().unwrap();

        let set = FirmwareSet::from_package(&zpath, false).unwrap();
        let slots: Vec<_> = set.files.iter().map(|f| f.slot.unwrap()).collect();
        assert_eq!(slots, vec![Slot::Bl, Slot::Ap, Slot::Cp, Slot::HomeCsc]);
        let set = FirmwareSet::from_package(&zpath, true).unwrap();
        assert!(set.files.iter().any(|f| f.slot == Some(Slot::Csc)));
    }
}
