//! # dc-samsung
//!
//! Clean-room implementation of Samsung's Download-mode ("Odin") protocol,
//! written from protocol analysis of Odin3 v3.14.4 — see
//! `docs/odin-protocol.md` for the reverse-engineering notes. No Samsung code
//! or binaries are used or shipped.
//!
//! Layers (each usable on its own):
//!
//! | module       | what it does                                               |
//! |--------------|------------------------------------------------------------|
//! | [`protocol`] | wire format: 1024-byte requests, 8-byte responses, IDs     |
//! | [`session`]  | `OdinSession<T: Transport>` – one method per RQT exchange  |
//! | [`pit`]      | Partition Information Table parse / serialize              |
//! | [`firmware`] | `.tar` / `.tar.md5` / `.zip` packages, MD5, LZ4, slots     |
//! | [`flash`]    | the full job: verify → connect → PIT → write → reboot      |
//! | [`mock`]     | an in-memory fake phone used by the tests                  |

pub mod error;
pub mod firmware;
pub mod flash;
pub mod mock;
pub mod pit;
pub mod protocol;
pub mod session;

pub use error::OdinError;
pub use firmware::{FirmwareSet, Slot, TarFile};
pub use flash::{build_plan, FlashOptions, Plan, PlanItem, SkipReason, run_flash, verify_files};
pub use pit::{Pit, PitEntry};
pub use session::OdinSession;

use dc_core::{BackendInfo, DeviceMode, Vendor, VendorBackend};

pub struct SamsungBackend {
    info: BackendInfo,
}

impl Default for SamsungBackend {
    fn default() -> Self {
        Self {
            info: BackendInfo {
                vendor: Vendor::Samsung,
                name: "Samsung Download Mode (Odin protocol)",
                flash_modes: &[DeviceMode::SamsungDownload],
                package_extensions: &["zip", "tar", "md5"],
            },
        }
    }
}

impl VendorBackend for SamsungBackend {
    fn info(&self) -> &BackendInfo {
        &self.info
    }
}
