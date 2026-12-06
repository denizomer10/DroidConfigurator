//! An in-memory Samsung phone in download mode.
//!
//! Implements [`Transport`] and answers like a bootloader, so the whole
//! flashing pipeline can be exercised without hardware (and used in the CLI's
//! `--simulate` mode). Written partitions are kept in memory for inspection.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dc_core::{Transport, TransportError};

use crate::pit::Pit;
use crate::protocol::{self as p, Request, Response};

#[derive(Debug, Clone, Default)]
pub struct MockState {
    pub partitions: HashMap<u32, Vec<u8>>,
    pub total_bytes: u64,
    pub erased: bool,
    pub new_pit: Option<Vec<u8>>,
    pub session_ended: bool,
    pub rebooted: bool,
    pub rebooted_to_download: bool,
    /// Every request seen, in order (kind, sub, params).
    pub requests: Vec<(i32, i32, Vec<i32>)>,
}

#[derive(Debug)]
enum Phase {
    Handshake,
    Control,
    PitData(usize),
    FileData { parts_left: usize },
}

pub struct MockDevice {
    pub pit: Pit,
    pub model: String,
    pub protocol_version: u16,
    /// Make `0x66/3` fail for this partition id (fault injection).
    pub fail_partition: Option<u32>,
    /// Bootloader accepts `0x67/2` (Galaxy A50 does not).
    pub supports_reboot_to_download: bool,
    phase: Phase,
    part_size: usize,
    replies: VecDeque<Vec<u8>>,
    /// Bytes received for the file being flashed.
    current: Vec<u8>,
    /// Offset in `current` where the running sequence started.
    seq_start: usize,
    flashing_pit: bool,
    state: Arc<Mutex<MockState>>,
}

impl MockDevice {
    pub fn new(pit: Pit) -> Self {
        Self {
            pit,
            model: "SM-S918B".into(),
            protocol_version: 4,
            fail_partition: None,
            supports_reboot_to_download: true,
            phase: Phase::Handshake,
            part_size: p::DEFAULT_PART_SIZE as usize,
            replies: VecDeque::new(),
            current: Vec::new(),
            seq_start: 0,
            flashing_pit: false,
            state: Arc::default(),
        }
    }

    /// Shared handle to what the "phone" received; stays valid after the
    /// device is moved into a session.
    pub fn state(&self) -> Arc<Mutex<MockState>> {
        self.state.clone()
    }

    fn reply(&mut self, id: i32, value: i32) {
        self.replies.push_back(Response { id, value }.encode().to_vec());
    }

    fn device_info_blob(&self) -> Vec<u8> {
        let mut v = b"DI\x00\x01".to_vec();
        v.extend_from_slice(format!("MODEL={}\0SALES=OXM\0FWVER=S918BXXU3BWK5\0", self.model).as_bytes());
        v
    }

    fn control(&mut self, r: Request) {
        use p::kind::*;
        self.state.lock().unwrap().requests.push((r.kind, r.sub, r.params.clone()));
        let param = |i: usize| r.params.get(i).copied().unwrap_or(0);
        match (r.kind, r.sub) {
            (SESSION, p::session::BEGIN) => {
                let v = ((self.protocol_version as i32) << 16) | p::FLAG_COMPRESSED_DOWNLOAD;
                self.reply(SESSION, v);
            }
            (SESSION, p::session::PART_SIZE) => {
                self.part_size = param(0) as usize;
                self.reply(SESSION, 0);
            }
            (SESSION, p::session::TOTAL_BYTES) => {
                self.state.lock().unwrap().total_bytes = (param(0) as u32 as u64) | ((param(1) as u32 as u64) << 32);
                self.reply(SESSION, 0);
            }
            (SESSION, p::session::ERASE) => {
                self.state.lock().unwrap().erased = true;
                self.reply(SESSION, 0);
            }
            (SESSION, _) => self.reply(SESSION, 0),

            (DEVICE_INFO, p::device_info::BEGIN) => {
                let n = self.device_info_blob().len() as i32;
                self.reply(DEVICE_INFO, n);
            }
            (DEVICE_INFO, p::device_info::PART) => {
                let blob = self.device_info_blob();
                self.send_chunk(&blob, param(0) as usize);
            }
            (DEVICE_INFO, _) => self.reply(DEVICE_INFO, 0),

            (PIT, p::pit::DUMP) => {
                let n = self.pit.to_bytes().len() as i32;
                self.reply(PIT, n);
            }
            (PIT, p::pit::PART) if self.flashing_pit => {
                self.phase = Phase::PitData(param(0) as usize);
                self.reply(PIT, 0);
            }
            (PIT, p::pit::PART) => {
                let bytes = self.pit.to_bytes();
                self.send_chunk(&bytes, param(0) as usize);
            }
            (PIT, p::pit::FLASH) => {
                self.flashing_pit = true;
                self.reply(PIT, 0);
            }
            (PIT, p::pit::END) => {
                self.flashing_pit = false;
                self.reply(PIT, 0);
            }

            (FILE, p::file::FLASH) => {
                self.current.clear();
                self.seq_start = 0;
                self.reply(FILE, 0);
            }
            (FILE, p::file::PART) => {
                let aligned = param(0) as usize;
                self.phase = Phase::FileData { parts_left: aligned.div_ceil(self.part_size) };
                self.reply(FILE, 0);
            }
            (FILE, p::file::END) => {
                let seq = param(1) as usize;
                let id = param(4) as u32;
                // drop the zero padding of the sequence's last part
                self.current.truncate(self.seq_start + seq);
                self.seq_start = self.current.len();
                if self.fail_partition == Some(id) {
                    self.reply(Response::FAIL_ID, 0x10);
                    return;
                }
                if param(5) == 1 {
                    let data = std::mem::take(&mut self.current);
                    self.seq_start = 0;
                    self.state.lock().unwrap().partitions.insert(id, data);
                }
                self.reply(FILE, 0);
            }

            (CLOSE, p::close::REBOOT_TO_DOWNLOAD) if !self.supports_reboot_to_download => {
                self.reply(Response::FAIL_ID, 0);
            }
            (CLOSE, sub) => {
                let mut st = self.state.lock().unwrap();
                match sub {
                    p::close::END_SESSION => st.session_ended = true,
                    p::close::REBOOT => st.rebooted = true,
                    p::close::REBOOT_TO_DOWNLOAD => st.rebooted_to_download = true,
                    _ => {}
                }
                drop(st);
                self.reply(CLOSE, 0);
            }
            (kind, _) => self.reply(Response::FAIL_ID, kind),
        }
    }

    fn send_chunk(&mut self, blob: &[u8], idx: usize) {
        let start = (idx * p::DEVICE_CHUNK).min(blob.len());
        let end = (start + p::DEVICE_CHUNK).min(blob.len());
        self.replies.push_back(blob[start..end].to_vec());
    }
}

impl Transport for MockDevice {
    fn write(&mut self, data: &[u8], _timeout: Duration) -> Result<(), TransportError> {
        match self.phase {
            Phase::Handshake => {
                if data == p::HANDSHAKE_REQUEST {
                    self.replies.push_back(p::HANDSHAKE_REPLY.to_vec());
                    self.phase = Phase::Control;
                }
            }
            Phase::PitData(len) => {
                self.state.lock().unwrap().new_pit = Some(data[..len.min(data.len())].to_vec());
                self.phase = Phase::Control;
                self.reply(p::kind::PIT, 0);
            }
            Phase::FileData { parts_left } => {
                if data.len() != self.part_size {
                    return Err(TransportError::Other(format!(
                        "mock: data part of {} bytes, expected {}",
                        data.len(),
                        self.part_size
                    )));
                }
                self.current.extend_from_slice(data);
                let idx = (self.current.len() - self.seq_start) / self.part_size - 1;
                self.reply(0, idx as i32);
                self.phase = if parts_left > 1 { Phase::FileData { parts_left: parts_left - 1 } } else { Phase::Control };
            }
            Phase::Control => {
                let Some(r) = Request::decode(data) else {
                    return Err(TransportError::Other(format!("mock: {}-byte write is not a request", data.len())));
                };
                self.control(r);
            }
        }
        Ok(())
    }

    fn read(&mut self, buf: &mut [u8], _timeout: Duration) -> Result<usize, TransportError> {
        let r = self.replies.pop_front().ok_or(TransportError::Timeout)?;
        let n = r.len().min(buf.len());
        buf[..n].copy_from_slice(&r[..n]);
        if n < r.len() {
            self.replies.push_front(r[n..].to_vec()); // stream semantics: keep the rest
        }
        Ok(n)
    }
}
