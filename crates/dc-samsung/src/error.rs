use dc_core::TransportError;

#[derive(Debug, thiserror::Error)]
pub enum OdinError {
    #[error("transport: {0}")]
    Transport(#[from] TransportError),
    #[error("phone does not respond to the handshake – restart it into Download mode (Vol↓+Power, then Vol↑+Vol↓) and try again")]
    NotResponding,
    #[error("handshake failed: expected \"LOKE\", got {0:02x?}")]
    Handshake(Vec<u8>),
    #[error("request {kind:#x}/{sub} rejected by device (code {code:#010x})")]
    Rejected { kind: i32, sub: i32, code: i32 },
    #[error("unexpected response to {kind:#x}/{sub}: id {got:#x}")]
    UnexpectedResponse { kind: i32, sub: i32, got: i32 },
    #[error("short response: {0} bytes")]
    ShortResponse(usize),
    #[error("PIT: {0}")]
    Pit(String),
    #[error("firmware: {0}")]
    Firmware(String),
    #[error("MD5 mismatch in {file}: expected {expected}, computed {actual}")]
    Md5Mismatch { file: String, expected: String, actual: String },
    #[error("partition device type {0} is not supported")]
    UnsupportedDeviceType(u32),
    #[error("cancelled by user")]
    Cancelled,
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T, E = OdinError> = std::result::Result<T, E>;
