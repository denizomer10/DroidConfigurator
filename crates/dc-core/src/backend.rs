//! Contract every vendor module implements so the app can treat them uniformly.

use crate::device::{DeviceMode, Vendor};

/// Static description of a vendor backend (shown in the UI, used for routing).
#[derive(Debug, Clone)]
pub struct BackendInfo {
    pub vendor: Vendor,
    pub name: &'static str,
    /// Modes this backend can flash in.
    pub flash_modes: &'static [DeviceMode],
    /// Firmware file extensions accepted by the single-file "auto" picker.
    pub package_extensions: &'static [&'static str],
}

/// Implemented by `dc-samsung`, later `dc-fastboot` (Pixel) and `dc-xiaomi`.
pub trait VendorBackend: Send + Sync {
    fn info(&self) -> &BackendInfo;

    /// Whether this backend can flash a device in `mode`.
    fn supports(&self, vendor: Vendor, mode: DeviceMode) -> bool {
        let info = self.info();
        info.vendor == vendor && info.flash_modes.contains(&mode)
    }
}
