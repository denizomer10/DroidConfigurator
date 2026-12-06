use std::time::Duration;

#[derive(Debug, thiserror::Error)]
pub enum TransportError {
    #[error("timed out")]
    Timeout,
    #[error("device disconnected")]
    Disconnected,
    #[error("endpoint stalled")]
    Stall,
    #[error("short write: {written} of {expected} bytes")]
    ShortWrite { written: usize, expected: usize },
    #[error("usb error: {0}")]
    Other(String),
}

/// A bidirectional bulk byte pipe to a device.
///
/// Implemented by `dc-usb` (real hardware) and by the mock devices used in
/// each backend's tests.
pub trait Transport: Send {
    /// Write the whole buffer as one bulk transfer.
    fn write(&mut self, data: &[u8], timeout: Duration) -> Result<(), TransportError>;

    /// Read one bulk transfer into `buf`, returning the number of bytes received.
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> Result<usize, TransportError>;

    /// Send a zero-length packet (some bootloaders need it as a frame delimiter).
    fn write_zlp(&mut self, timeout: Duration) -> Result<(), TransportError> {
        self.write(&[], timeout)
    }

    /// Max packet size of the IN endpoint (reads are rounded up to this).
    fn max_packet_size(&self) -> usize {
        512
    }
}

impl<T: Transport + ?Sized> Transport for Box<T> {
    fn write(&mut self, data: &[u8], timeout: Duration) -> Result<(), TransportError> {
        (**self).write(data, timeout)
    }
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> Result<usize, TransportError> {
        (**self).read(buf, timeout)
    }
    fn write_zlp(&mut self, timeout: Duration) -> Result<(), TransportError> {
        (**self).write_zlp(timeout)
    }
    fn max_packet_size(&self) -> usize {
        (**self).max_packet_size()
    }
}
