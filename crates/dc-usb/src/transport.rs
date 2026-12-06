use std::time::Duration;

use dc_core::{Transport, TransportError};
use nusb::descriptors::TransferType;
use nusb::transfer::{Buffer, Bulk, Direction, In, Out, TransferError};
use nusb::{Endpoint, Interface, MaybeFuture};

#[derive(Debug, thiserror::Error)]
pub enum UsbOpenError {
    #[error("device {0} not found (unplugged?)")]
    NotFound(String),
    #[error("no interface with a bulk IN/OUT endpoint pair")]
    NoBulkInterface,
    #[error("cannot open/claim the device: {0}")]
    Os(#[from] nusb::Error),
    #[error("serial port: {0}")]
    Serial(String),
    #[error("cannot read the active configuration: {0}")]
    Config(String),
}

/// Bulk IN/OUT pair on one claimed interface.
pub struct BulkTransport {
    _interface: Interface,
    ep_in: Endpoint<Bulk, In>,
    ep_out: Endpoint<Bulk, Out>,
}

fn map_err(e: TransferError) -> TransportError {
    match e {
        TransferError::Cancelled => TransportError::Timeout,
        TransferError::Stall => TransportError::Stall,
        TransferError::Disconnected => TransportError::Disconnected,
        other => TransportError::Other(other.to_string()),
    }
}

/// Open the first interface of the device at `key` (as produced by
/// [`crate::scan`]) that exposes a bulk IN + bulk OUT endpoint pair, preferring
/// CDC-Data (class 0x0A), which is what Samsung Download mode and fastboot use.
pub fn open_bulk_pair(key: &str) -> Result<BulkTransport, UsbOpenError> {
    let info = nusb::list_devices()
        .wait()?
        .find(|d| {
            #[cfg(target_os = "linux")]
            {
                d.sysfs_path().display().to_string() == key
            }
            #[cfg(not(target_os = "linux"))]
            {
                format!("{:?}", d.id()) == key
            }
        })
        .ok_or_else(|| UsbOpenError::NotFound(key.to_owned()))?;
    let device = info.open().wait()?;
    let config = device.active_configuration().map_err(|e| UsbOpenError::Config(e.to_string()))?;

    // (interface number, in addr, out addr, class)
    let mut candidates = Vec::new();
    for alt in config.interface_alt_settings() {
        let mut ep_in = None;
        let mut ep_out = None;
        for ep in alt.endpoints() {
            if ep.transfer_type() != TransferType::Bulk {
                continue;
            }
            match ep.direction() {
                Direction::In => ep_in = ep_in.or(Some(ep.address())),
                Direction::Out => ep_out = ep_out.or(Some(ep.address())),
            }
        }
        if let (Some(i), Some(o)) = (ep_in, ep_out) {
            candidates.push((alt.interface_number(), i, o, alt.class()));
        }
    }
    candidates.sort_by_key(|c| if c.3 == 0x0a { 0 } else { 1 });
    let &(num, in_addr, out_addr, _) = candidates.first().ok_or(UsbOpenError::NoBulkInterface)?;

    let interface = device.detach_and_claim_interface(num).wait()?;
    let ep_in = interface.endpoint::<Bulk, In>(in_addr)?;
    let ep_out = interface.endpoint::<Bulk, Out>(out_addr)?;
    log::info!("claimed interface {num} (in {in_addr:#04x}, out {out_addr:#04x})");
    Ok(BulkTransport { _interface: interface, ep_in, ep_out })
}

impl Transport for BulkTransport {
    fn write(&mut self, data: &[u8], timeout: Duration) -> Result<(), TransportError> {
        let mut buf = self.ep_out.allocate(data.len());
        buf.extend_from_slice(data);
        let c = self.ep_out.transfer_blocking(buf, timeout);
        c.status.map_err(map_err)?;
        if c.actual_len != data.len() {
            return Err(TransportError::ShortWrite { written: c.actual_len, expected: data.len() });
        }
        // A transfer that is an exact multiple of the packet size is only
        // complete for the device after a zero-length packet. Samsung's
        // bootloader waits for it (Odin gets it from usbser, Heimdall sends it
        // explicitly); without it every reply arrives one request late.
        let mps = self.ep_out.max_packet_size().max(1);
        if !data.is_empty() && data.len() % mps == 0 {
            self.write_zlp(timeout)?;
        }
        Ok(())
    }

    fn write_zlp(&mut self, timeout: Duration) -> Result<(), TransportError> {
        let c = self.ep_out.transfer_blocking(Buffer::new(0), timeout);
        c.status.map_err(map_err)
    }

    fn read(&mut self, out: &mut [u8], timeout: Duration) -> Result<usize, TransportError> {
        let mps = self.ep_in.max_packet_size().max(1);
        let req = out.len().div_ceil(mps).max(1) * mps;
        let buf = Buffer::new(req);
        let c = self.ep_in.transfer_blocking(buf, timeout);
        c.status.map_err(map_err)?;
        let n = c.actual_len.min(out.len());
        out[..n].copy_from_slice(&c.buffer[..n]);
        Ok(n)
    }

    fn max_packet_size(&self) -> usize {
        self.ep_in.max_packet_size()
    }
}
