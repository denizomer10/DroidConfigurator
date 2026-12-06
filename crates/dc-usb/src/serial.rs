//! Serial (CDC-ACM) transport for Windows (`COMx`) and macOS (`/dev/cu.usbmodem*`).

use std::io::{ErrorKind, Read, Write};
use std::time::Duration;

use dc_core::{Transport, TransportError};

pub struct SerialTransport {
    port: Box<dyn serialport::SerialPort>,
    pub name: String,
}

/// Find the CDC port of a device by VID/PID (and serial number if known).
pub fn find_port(vid: u16, pid: u16, serial: Option<&str>) -> Option<String> {
    let ports = serialport::available_ports().ok()?;
    let mut matches = ports.into_iter().filter_map(|p| match p.port_type {
        serialport::SerialPortType::UsbPort(u) if u.vid == vid && u.pid == pid => Some((p.port_name, u.serial_number)),
        _ => None,
    });
    let all: Vec<_> = matches.by_ref().collect();
    all.iter()
        .find(|(_, s)| serial.is_some() && s.as_deref() == serial)
        .or_else(|| all.first())
        // macOS lists both tty.* and cu.*; cu.* does not wait for carrier.
        .map(|(n, _)| n.replace("/dev/tty.", "/dev/cu."))
}

impl SerialTransport {
    pub fn open(name: &str) -> Result<Self, TransportError> {
        let port = serialport::new(name, 115_200)
            .timeout(Duration::from_secs(5))
            .open()
            .map_err(|e| TransportError::Other(format!("{name}: {e}")))?;
        Ok(Self { port, name: name.to_owned() })
    }
}

impl Transport for SerialTransport {
    fn write(&mut self, data: &[u8], timeout: Duration) -> Result<(), TransportError> {
        if data.is_empty() {
            return Ok(()); // no ZLP concept on a COM port
        }
        let _ = self.port.set_timeout(timeout);
        self.port.write_all(data).map_err(io_err)?;
        self.port.flush().map_err(io_err)
    }

    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> Result<usize, TransportError> {
        let _ = self.port.set_timeout(timeout);
        self.port.read(buf).map_err(io_err)
    }
}

fn io_err(e: std::io::Error) -> TransportError {
    match e.kind() {
        ErrorKind::TimedOut | ErrorKind::WouldBlock => TransportError::Timeout,
        ErrorKind::BrokenPipe | ErrorKind::NotConnected | ErrorKind::NotFound => TransportError::Disconnected,
        _ => TransportError::Other(e.to_string()),
    }
}
