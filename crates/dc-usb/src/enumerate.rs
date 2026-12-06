use std::collections::HashMap;

use dc_core::{classify, DetectedDevice, UsbId};
use nusb::MaybeFuture;

fn key_of(info: &nusb::DeviceInfo) -> String {
    #[cfg(target_os = "linux")]
    {
        info.sysfs_path().display().to_string()
    }
    #[cfg(not(target_os = "linux"))]
    {
        format!("{:?}", info.id())
    }
}

/// Snapshot of all phones currently attached.
pub fn scan() -> Vec<DetectedDevice> {
    let Ok(list) = nusb::list_devices().wait() else {
        return Vec::new();
    };
    list.filter_map(|info| {
        let (vendor, mode) = classify(
            info.vendor_id(),
            info.product_id(),
            info.manufacturer_string(),
            info.product_string(),
        )?;
        // Download mode reports a generic gadget name; the real model is
        // learned later from the Odin device-info request.
        let generic = |s: &str| {
            let s = s.to_ascii_lowercase();
            s.contains("gadget serial") || s.contains("usb") || s.contains("android")
        };
        let name = match info.product_string() {
            Some(p) if !generic(p) => p.to_owned(),
            _ => match mode {
                dc_core::DeviceMode::SamsungDownload => "Samsung Galaxy".to_owned(),
                _ => format!("{vendor} cihazı"),
            },
        };
        Some(DetectedDevice {
            key: key_of(&info),
            vendor,
            mode,
            usb: UsbId { vid: info.vendor_id(), pid: info.product_id() },
            name,
            serial: info.serial_number().map(str::to_owned),
        })
    })
    .collect()
}

/// Diff-based watcher: call [`DeviceWatcher::poll`] periodically (e.g. every
/// 500 ms from a timer) and get added / removed devices.
#[derive(Default)]
pub struct DeviceWatcher {
    known: HashMap<String, DetectedDevice>,
}

pub struct Changes {
    pub added: Vec<DetectedDevice>,
    pub removed: Vec<DetectedDevice>,
}

impl DeviceWatcher {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn current(&self) -> impl Iterator<Item = &DetectedDevice> {
        self.known.values()
    }

    pub fn poll(&mut self) -> Changes {
        let now: HashMap<String, DetectedDevice> =
            scan().into_iter().map(|d| (d.key.clone(), d)).collect();
        let added = now
            .iter()
            .filter(|(k, v)| self.known.get(*k) != Some(*v))
            .map(|(_, v)| v.clone())
            .collect();
        let removed = self
            .known
            .iter()
            .filter(|(k, _)| !now.contains_key(*k))
            .map(|(_, v)| v.clone())
            .collect();
        self.known = now;
        Changes { added, removed }
    }
}
