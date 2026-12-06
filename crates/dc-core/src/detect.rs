//! USB VID/PID classification.
//!
//! Kept as a plain table so adding a new phone/mode is a one-line change.

use crate::device::{DeviceMode, Vendor};

pub const VID_SAMSUNG: u16 = 0x04e8;
pub const VID_GOOGLE: u16 = 0x18d1;
pub const VID_XIAOMI: u16 = 0x2717;
pub const VID_QUALCOMM: u16 = 0x05c6;
pub const VID_MEDIATEK: u16 = 0x0e8d;

/// Samsung Download-mode product IDs (Odin/LOKE protocol).
pub const SAMSUNG_DOWNLOAD_PIDS: &[u16] = &[0x6601, 0x685d, 0x68c3];

struct Rule {
    vid: u16,
    /// `None` = any PID of this vendor.
    pid: Option<u16>,
    vendor: Vendor,
    mode: DeviceMode,
}

const RULES: &[Rule] = &[
    // Samsung
    Rule { vid: VID_SAMSUNG, pid: Some(0x6601), vendor: Vendor::Samsung, mode: DeviceMode::SamsungDownload },
    Rule { vid: VID_SAMSUNG, pid: Some(0x685d), vendor: Vendor::Samsung, mode: DeviceMode::SamsungDownload },
    Rule { vid: VID_SAMSUNG, pid: Some(0x68c3), vendor: Vendor::Samsung, mode: DeviceMode::SamsungDownload },
    Rule { vid: VID_SAMSUNG, pid: Some(0x6860), vendor: Vendor::Samsung, mode: DeviceMode::Normal },
    Rule { vid: VID_SAMSUNG, pid: None, vendor: Vendor::Samsung, mode: DeviceMode::Unknown },
    // Google / generic AOSP bootloader
    Rule { vid: VID_GOOGLE, pid: Some(0x4ee0), vendor: Vendor::Google, mode: DeviceMode::Fastboot },
    Rule { vid: VID_GOOGLE, pid: Some(0x4ee7), vendor: Vendor::Google, mode: DeviceMode::Adb },
    Rule { vid: VID_GOOGLE, pid: Some(0x4ee2), vendor: Vendor::Google, mode: DeviceMode::Adb },
    Rule { vid: VID_GOOGLE, pid: Some(0x4ee1), vendor: Vendor::Google, mode: DeviceMode::Normal },
    // Xiaomi fastboot enumerates with the Google VID and PID 0xd00d.
    Rule { vid: VID_GOOGLE, pid: Some(0xd00d), vendor: Vendor::Xiaomi, mode: DeviceMode::Fastboot },
    Rule { vid: VID_GOOGLE, pid: None, vendor: Vendor::Google, mode: DeviceMode::Unknown },
    // Xiaomi
    Rule { vid: VID_XIAOMI, pid: Some(0xff48), vendor: Vendor::Xiaomi, mode: DeviceMode::Adb },
    Rule { vid: VID_XIAOMI, pid: Some(0xff40), vendor: Vendor::Xiaomi, mode: DeviceMode::Normal },
    Rule { vid: VID_XIAOMI, pid: None, vendor: Vendor::Xiaomi, mode: DeviceMode::Unknown },
    Rule { vid: VID_QUALCOMM, pid: Some(0x9008), vendor: Vendor::Xiaomi, mode: DeviceMode::QualcommEdl },
    Rule { vid: VID_MEDIATEK, pid: Some(0x0003), vendor: Vendor::Xiaomi, mode: DeviceMode::MediatekBrom },
];

/// Classify a USB device.
///
/// `product` / `manufacturer` strings refine ambiguous cases (e.g. a Xiaomi
/// in fastboot that reports the generic Google VID/PID `18d1:4ee0`).
pub fn classify(
    vid: u16,
    pid: u16,
    manufacturer: Option<&str>,
    product: Option<&str>,
) -> Option<(Vendor, DeviceMode)> {
    let rule = RULES
        .iter()
        .find(|r| r.vid == vid && r.pid == Some(pid))
        .or_else(|| RULES.iter().find(|r| r.vid == vid && r.pid.is_none()))?;

    let mut vendor = rule.vendor;
    let text = format!(
        "{} {}",
        manufacturer.unwrap_or_default(),
        product.unwrap_or_default()
    )
    .to_ascii_lowercase();
    if vendor == Vendor::Google && (text.contains("xiaomi") || text.contains("redmi") || text.contains("poco")) {
        vendor = Vendor::Xiaomi;
    }
    Some((vendor, rule.mode))
}

pub fn is_samsung_download(vid: u16, pid: u16) -> bool {
    vid == VID_SAMSUNG && SAMSUNG_DOWNLOAD_PIDS.contains(&pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samsung_download() {
        assert_eq!(classify(0x04e8, 0x685d, None, None), Some((Vendor::Samsung, DeviceMode::SamsungDownload)));
    }

    #[test]
    fn xiaomi_fastboot_by_pid_and_string() {
        assert_eq!(classify(0x18d1, 0xd00d, None, None), Some((Vendor::Xiaomi, DeviceMode::Fastboot)));
        assert_eq!(
            classify(0x18d1, 0x4ee0, Some("Xiaomi"), Some("Android")),
            Some((Vendor::Xiaomi, DeviceMode::Fastboot))
        );
        assert_eq!(classify(0x18d1, 0x4ee0, Some("Google"), Some("Pixel 8")), Some((Vendor::Google, DeviceMode::Fastboot)));
    }

    #[test]
    fn unknown_vendor() {
        assert_eq!(classify(0x1234, 0x5678, None, None), None);
    }
}
