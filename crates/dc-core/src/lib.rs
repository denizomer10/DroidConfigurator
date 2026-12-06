//! # dc-core
//!
//! Vendor-agnostic building blocks shared by every DroidConfigurator module:
//!
//! * [`device`]   – what a connected phone is (vendor, mode, name)
//! * [`detect`]   – USB VID/PID → vendor/mode classification table
//! * [`transport`]– the byte pipe a protocol driver talks over (USB bulk, mock, …)
//! * [`progress`] – events + cancellation shared by every long-running job
//! * [`backend`]  – the trait each vendor module (Samsung, Pixel, Xiaomi) implements
//!
//! Nothing in here depends on a USB library or on the GUI, so every vendor
//! crate can be tested in isolation with a mock transport.

pub mod backend;
pub mod detect;
pub mod device;
pub mod progress;
pub mod transport;

pub use backend::{BackendInfo, VendorBackend};
pub use detect::classify;
pub use device::{DetectedDevice, DeviceMode, UsbId, Vendor};
pub use progress::{CancelToken, Event, EventSink, Level};
pub use transport::{Transport, TransportError};
