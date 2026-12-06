//! # dc-usb
//!
//! Cross-platform USB access built on [`nusb`] (no libusb, no C toolchain).
//!
//! * Linux   – usbfs; the `cdc_acm` kernel driver is detached automatically.
//! * macOS   – IOKit.
//! * Windows / macOS – the OS CDC driver owns Samsung Download mode, so when
//!   the interface cannot be claimed we fall back to its COM / tty port, the
//!   same path Odin uses. No driver swap and no admin rights needed.

mod enumerate;
#[cfg(any(windows, target_os = "macos"))]
pub mod serial;
mod transport;

pub use enumerate::{scan, DeviceWatcher};
pub use transport::{open_bulk_pair, BulkTransport, UsbOpenError};

use dc_core::{DetectedDevice, Transport};

/// Open the best transport for a detected device: raw USB bulk first, then
/// (Windows/macOS) the CDC serial port.
pub fn open_device(dev: &DetectedDevice) -> Result<Box<dyn Transport>, UsbOpenError> {
    match open_bulk_pair(&dev.key) {
        Ok(t) => Ok(Box::new(t)),
        #[cfg(any(windows, target_os = "macos"))]
        Err(e) => {
            let Some(port) = serial::find_port(dev.usb.vid, dev.usb.pid, dev.serial.as_deref()) else {
                return Err(e);
            };
            log::info!("USB claim failed ({e}); using serial port {port}");
            serial::SerialTransport::open(&port)
                .map(|t| Box::new(t) as Box<dyn Transport>)
                .map_err(|se| UsbOpenError::Serial(se.to_string()))
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        Err(e) => Err(e),
    }
}

/// True when opening failed only because of missing OS permissions
/// (fixable with `dc_setup::install_usb_access`).
pub fn is_permission_error(e: &UsbOpenError) -> bool {
    matches!(e, UsbOpenError::Os(err) if err.kind() == nusb::ErrorKind::PermissionDenied)
}
