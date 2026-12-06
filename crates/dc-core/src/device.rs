use std::fmt;

/// Phone maker. Each one maps to a GUI tab and a backend crate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Vendor {
    Samsung,
    Google,
    Xiaomi,
    Unknown,
}

impl Vendor {
    pub const ALL: [Vendor; 3] = [Vendor::Samsung, Vendor::Google, Vendor::Xiaomi];

    pub fn display_name(self) -> &'static str {
        match self {
            Vendor::Samsung => "Samsung",
            Vendor::Google => "Google Pixel",
            Vendor::Xiaomi => "Xiaomi",
            Vendor::Unknown => "Unknown",
        }
    }

    /// Index of the GUI tab for this vendor.
    pub fn tab_index(self) -> Option<usize> {
        Vendor::ALL.iter().position(|v| *v == self)
    }
}

impl fmt::Display for Vendor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.display_name())
    }
}

/// Which boot mode the device is currently in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeviceMode {
    /// Samsung "Download mode" (Odin / LOKE protocol).
    SamsungDownload,
    /// Android bootloader fastboot.
    Fastboot,
    /// Normal Android with ADB enabled.
    Adb,
    /// Qualcomm Emergency Download (9008) – Xiaomi EDL.
    QualcommEdl,
    /// MediaTek BootROM / preloader.
    MediatekBrom,
    /// Regular MTP/charging connection – can only be rebooted via ADB.
    Normal,
    Unknown,
}

impl DeviceMode {
    pub fn display_name(self) -> &'static str {
        match self {
            DeviceMode::SamsungDownload => "Download Mode (Odin)",
            DeviceMode::Fastboot => "Fastboot",
            DeviceMode::Adb => "ADB",
            DeviceMode::QualcommEdl => "Qualcomm EDL (9008)",
            DeviceMode::MediatekBrom => "MediaTek BROM",
            DeviceMode::Normal => "Normal",
            DeviceMode::Unknown => "Unknown",
        }
    }
}

impl fmt::Display for DeviceMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.display_name())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct UsbId {
    pub vid: u16,
    pub pid: u16,
}

impl fmt::Display for UsbId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04x}:{:04x}", self.vid, self.pid)
    }
}

/// A phone found on the bus.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedDevice {
    /// Stable per-connection key (bus/port path) used to de-duplicate hotplug events.
    pub key: String,
    pub vendor: Vendor,
    pub mode: DeviceMode,
    pub usb: UsbId,
    /// Human readable name (USB product string, later refined by the backend,
    /// e.g. Odin device-info → "SM-S918B").
    pub name: String,
    pub serial: Option<String>,
}

impl DetectedDevice {
    pub fn summary(&self) -> String {
        format!("{} · {} · {} [{}]", self.vendor, self.name, self.mode, self.usb)
    }
}
