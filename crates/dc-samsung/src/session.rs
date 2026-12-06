//! One method per protocol exchange. Ordering/policy lives in [`crate::flash`].

use std::io::Read;
use std::time::Duration;

use dc_core::{CancelToken, Transport};

use crate::error::{OdinError, Result};
use crate::pit::PitEntry;
use crate::protocol::{self as p, Request, Response};

/// Timeouts. Odin waits up to 300 s for any reply (erase / commit of a large
/// sequence can take minutes), so replies get the long one.
#[derive(Debug, Clone, Copy)]
pub struct Timeouts {
    pub handshake: Duration,
    pub write: Duration,
    /// Ordinary control replies.
    pub reply: Duration,
    /// Replies that wait for flash commits (end of sequence, erase, PIT write).
    pub commit: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            handshake: Duration::from_secs(5),
            write: Duration::from_secs(60),
            reply: Duration::from_secs(20),
            commit: Duration::from_secs(300),
        }
    }
}

/// What the bootloader told us in `BEGIN_SESSION`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SessionInfo {
    pub raw: i32,
    /// Bootloader protocol version (high 16 bits of the reply).
    pub protocol_version: u16,
    /// Device accepts LZ4-compressed transfers (protocol ≥ 3 and flag 0x8000).
    pub supports_compressed: bool,
}

/// Device-info block returned by `0x69` (protocol ≥ 4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    pub raw: Vec<u8>,
}

impl DeviceInfo {
    /// Printable ASCII strings (len ≥ 3) found in the blob.
    pub fn strings(&self) -> Vec<String> {
        self.raw
            .split(|b| !(0x20..0x7f).contains(b))
            .filter(|s| s.len() >= 3)
            .map(|s| String::from_utf8_lossy(s).into_owned())
            .collect()
    }

    /// Best effort model number, e.g. `SM-S918B`.
    pub fn model(&self) -> Option<String> {
        self.strings().into_iter().find_map(|s| {
            let i = s.find("SM-")?;
            let m: String = s[i..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
                .collect();
            (m.len() > 4).then_some(m)
        })
    }
}

pub struct OdinSession<T: Transport> {
    transport: T,
    pub timeouts: Timeouts,
    pub info: SessionInfo,
    /// Bytes per data part (set by `BEGIN_SESSION` negotiation).
    pub part_size: u32,
}

impl<T: Transport> OdinSession<T> {
    pub fn new(transport: T) -> Self {
        Self {
            transport,
            timeouts: Timeouts::default(),
            info: SessionInfo::default(),
            part_size: p::DEFAULT_PART_SIZE,
        }
    }

    pub fn transport_mut(&mut self) -> &mut T {
        &mut self.transport
    }

    pub fn into_transport(self) -> T {
        self.transport
    }

    // ---------------------------------------------------------------- basics

    /// Read exactly `n` bytes. Works for packet transports (one read = one
    /// USB transfer) and for stream transports (serial/COM port) alike.
    fn read_exact(&mut self, n: usize, timeout: Duration) -> Result<Vec<u8>> {
        let mut buf = vec![0u8; n];
        let mut got = 0;
        while got < n {
            let k = self.transport.read(&mut buf[got..], timeout)?;
            log::trace!("← {k} bytes {:02x?}", &buf[got..got + k.min(32)]);
            if k == 0 {
                return Err(OdinError::ShortResponse(got));
            }
            got += k;
        }
        Ok(buf)
    }

    fn read_reply(&mut self, timeout: Duration) -> Result<Response> {
        let b = self.read_exact(p::RESPONSE_SIZE, timeout)?;
        Response::decode(&b).ok_or(OdinError::ShortResponse(b.len()))
    }

    /// Send a request. With `wait`, read the 8-byte reply and return its value.
    pub fn request(&mut self, req: &Request, wait: bool) -> Result<i32> {
        let slow = matches!(
            (req.kind, req.sub),
            (p::kind::FILE, p::file::END) | (p::kind::SESSION, p::session::ERASE) | (p::kind::PIT, p::pit::END)
        );
        self.request_with_timeout(req, wait, if slow { self.timeouts.commit } else { self.timeouts.reply })
    }

    pub fn request_with_timeout(&mut self, req: &Request, wait: bool, timeout: Duration) -> Result<i32> {
        log::debug!("→ {:#x}/{} {:?}", req.kind, req.sub, req.params);
        self.transport.write(&req.encode(), self.timeouts.write)?;
        if !wait {
            return Ok(0);
        }
        let r = self.read_reply(timeout)?;
        log::debug!("← {:#x} {:#x}", r.id, r.value);
        if r.is_fail() {
            return Err(OdinError::Rejected { kind: req.kind, sub: req.sub, code: r.value });
        }
        if r.id != req.kind {
            return Err(OdinError::UnexpectedResponse { kind: req.kind, sub: req.sub, got: r.id });
        }
        Ok(r.value)
    }

    fn rq(&mut self, kind: i32, sub: i32, params: &[i32]) -> Result<i32> {
        self.request(&Request::with_params(kind, sub, params), true)
    }

    /// Read a device → host bulk blob sent in 500-byte chunks (PIT dump, device info).
    fn read_chunked(&mut self, kind: i32, part_sub: i32, total: usize) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity(total);
        let mut idx = 0;
        while out.len() < total {
            self.request(&Request::with_params(kind, part_sub, &[idx]), false)?;
            let want = p::DEVICE_CHUNK.min(total - out.len());
            let chunk = self.read_exact(want, self.timeouts.reply)?;
            out.extend_from_slice(&chunk);
            idx += 1;
        }
        Ok(out)
    }

    // ---------------------------------------------------------------- session

    /// `"ODIN"` → `"LOKE"`.
    pub fn handshake(&mut self) -> Result<()> {
        // A wedged bootloader NAKs every write; fail fast with a clear message.
        let deaf = |e: dc_core::TransportError| match e {
            dc_core::TransportError::Timeout => OdinError::NotResponding,
            other => other.into(),
        };
        self.transport.write(p::HANDSHAKE_REQUEST, self.timeouts.handshake).map_err(deaf)?;
        let reply = self.read_exact(4, self.timeouts.handshake).map_err(|e| match e {
            OdinError::Transport(t) => deaf(t),
            other => other,
        })?;
        if reply != p::HANDSHAKE_REPLY {
            return Err(OdinError::Handshake(reply));
        }
        Ok(())
    }

    /// `0x64/0` + (protocol ≥ 2) `0x64/5` part-size negotiation.
    pub fn begin_session(&mut self, requested_part_size: Option<u32>) -> Result<SessionInfo> {
        let raw = self.rq(p::kind::SESSION, p::session::BEGIN, &[p::HOST_PROTOCOL_VERSION])?;
        let version = ((raw as u32) >> 16) as u16;
        self.info = SessionInfo {
            raw,
            protocol_version: version,
            supports_compressed: version >= 3 && raw & p::FLAG_COMPRESSED_DOWNLOAD != 0,
        };
        if version >= 2 {
            let size = match requested_part_size {
                Some(s) if s >= 0x20000 => s,
                _ => p::DEFAULT_PART_SIZE,
            };
            self.rq(p::kind::SESSION, p::session::PART_SIZE, &[size as i32])?;
            self.part_size = size;
        } else {
            // Legacy bootloaders: Heimdall-era fixed 128 KiB parts.
            self.part_size = 0x20000;
        }
        Ok(self.info)
    }

    /// `0x64/2` total number of bytes that will be written this session.
    pub fn set_total_bytes(&mut self, total: u64) -> Result<()> {
        self.rq(p::kind::SESSION, p::session::TOTAL_BYTES, &[total as u32 as i32, (total >> 32) as u32 as i32])?;
        Ok(())
    }

    /// `0x64/7` – NAND erase (wipes user data).
    pub fn erase_userdata(&mut self) -> Result<()> {
        // Erasing a whole UFS/eMMC can take many minutes.
        let t = self.timeouts.commit.max(Duration::from_secs(1800));
        self.request_with_timeout(&Request::new(p::kind::SESSION, p::session::ERASE), true, t)?;
        Ok(())
    }

    /// `0x69/*` device-info block (protocol ≥ 4).
    pub fn device_info(&mut self) -> Result<DeviceInfo> {
        let size = self.rq(p::kind::DEVICE_INFO, p::device_info::BEGIN, &[])?;
        let size = usize::try_from(size).unwrap_or(0).min(64 * 1024);
        let raw = self.read_chunked(p::kind::DEVICE_INFO, p::device_info::PART, size)?;
        self.rq(p::kind::DEVICE_INFO, p::device_info::END, &[])?;
        Ok(DeviceInfo { raw })
    }

    // ---------------------------------------------------------------- PIT

    /// `0x65/1` … `0x65/3` – read the device PIT.
    pub fn dump_pit(&mut self) -> Result<Vec<u8>> {
        let size = self.rq(p::kind::PIT, p::pit::DUMP, &[])?;
        let size = usize::try_from(size).map_err(|_| OdinError::Pit(format!("bad size {size}")))?;
        if size == 0 || size > 1024 * 1024 {
            return Err(OdinError::Pit(format!("device reported PIT size {size}")));
        }
        let data = self.read_chunked(p::kind::PIT, p::pit::PART, size)?;
        self.rq(p::kind::PIT, p::pit::END, &[])?;
        Ok(data)
    }

    /// `0x65/0` … `0x65/3` – write a new PIT (re-partition).
    pub fn flash_pit(&mut self, pit: &[u8]) -> Result<()> {
        self.rq(p::kind::PIT, p::pit::FLASH, &[])?;
        self.rq(p::kind::PIT, p::pit::PART, &[pit.len() as i32])?;
        self.transport.write(pit, self.timeouts.write)?;
        let r = self.read_reply(self.timeouts.commit)?;
        if r.is_fail() {
            return Err(OdinError::Rejected { kind: p::kind::PIT, sub: p::pit::PART, code: r.value });
        }
        self.rq(p::kind::PIT, p::pit::END, &[pit.len() as i32])?;
        Ok(())
    }

    // ---------------------------------------------------------------- files

    /// Bytes per `0x66/2` sequence for a partition, as Odin computes it from
    /// the PIT device type (jump table at VA `0x436410`).
    pub fn sequence_size(entry: &PitEntry) -> Result<u32> {
        Ok(match entry.device_type {
            0 => {
                // OneNAND: derived from block geometry.
                let n = (entry.block_size_or_offset >> 7).max(1);
                let per = 800 / n;
                let mut v = entry.block_size_or_offset;
                if entry.attributes == 1 {
                    v += n * 4;
                }
                (v << 10).saturating_mul(per)
            }
            1 | 2 | 8 => 30 * 1024 * 1024,
            6 => 4 * 1024 * 1024,
            7 => 1024 * 1024,
            other => return Err(OdinError::UnsupportedDeviceType(other)),
        })
    }

    /// Stream `size` bytes from `data` into the partition described by `entry`.
    ///
    /// ```text
    /// 0x66/0                                   begin file
    /// repeat per sequence (≤ sequence_size):
    ///     0x66/2 [align128K(seq_len)]
    ///     part × N   (each exactly part_size bytes, zero padded) → 8-byte ack
    ///     0x66/3 [0, seq_len, bin_type, dev_type, id, is_last, 0, 0]
    /// ```
    pub fn flash_stream(
        &mut self,
        data: &mut dyn Read,
        size: u64,
        entry: &PitEntry,
        cancel: &CancelToken,
        on_progress: &mut dyn FnMut(u64),
    ) -> Result<()> {
        let part = self.part_size as usize;
        let seq_max = Self::sequence_size(entry)?.max(self.part_size) as u64;
        self.rq(p::kind::FILE, p::file::FLASH, &[])?;

        let mut remaining = size;
        let mut buf = vec![0u8; part];
        while remaining > 0 {
            let seq = remaining.min(seq_max) as u32;
            self.rq(p::kind::FILE, p::file::PART, &[p::aligned_sequence_len(seq) as i32])?;

            let mut seq_left = seq as usize;
            while seq_left > 0 {
                if cancel.is_cancelled() {
                    return Err(OdinError::Cancelled);
                }
                let n = seq_left.min(part);
                data.read_exact(&mut buf[..n])?;
                buf[n..].fill(0);
                self.transport.write(&buf, self.timeouts.write)?;
                let ack = self.read_reply(self.timeouts.commit)?;
                if ack.is_fail() {
                    return Err(OdinError::Rejected { kind: p::kind::FILE, sub: p::file::PART, code: ack.value });
                }
                seq_left -= n;
                on_progress(n as u64);
            }

            let is_last = remaining == seq as u64;
            self.rq(
                p::kind::FILE,
                p::file::END,
                &[
                    0,
                    seq as i32,
                    entry.binary_type as i32,
                    entry.device_type as i32,
                    entry.identifier as i32,
                    is_last as i32,
                    0,
                    0,
                ],
            )?;
            remaining -= seq as u64;
        }
        Ok(())
    }

    // ---------------------------------------------------------------- close

    /// `0x67/0` end session (device keeps running in download mode).
    pub fn end_session(&mut self) -> Result<()> {
        self.rq(p::kind::CLOSE, p::close::END_SESSION, &[])?;
        Ok(())
    }

    /// `0x67/1` reboot into the OS.
    pub fn reboot(&mut self) -> Result<()> {
        self.rq(p::kind::CLOSE, p::close::REBOOT, &[])?;
        Ok(())
    }

    /// Close the session and reboot – always back-to-back, since after a bare
    /// close the bootloader stops listening. `to_download` tries REBOOT_ODIN
    /// first and falls back to a normal reboot when the bootloader rejects it
    /// (e.g. Galaxy A50). Returns whether the phone went back to download mode.
    pub fn close_and_reboot(&mut self, to_download: bool) -> Result<bool> {
        self.end_session()?;
        if to_download {
            match self.reboot_to_download() {
                Ok(()) => return Ok(true),
                Err(OdinError::Rejected { .. }) => log::info!("REBOOT_ODIN not supported, normal reboot"),
                Err(e) => return Err(e),
            }
        }
        self.reboot()?;
        Ok(false)
    }

    /// `0x67/2` reboot back into download mode ("REBOOT_ODIN").
    pub fn reboot_to_download(&mut self) -> Result<()> {
        self.rq(p::kind::CLOSE, p::close::REBOOT_TO_DOWNLOAD, &[])?;
        Ok(())
    }
}
