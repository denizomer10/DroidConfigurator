//! Read-only diagnostics against a real phone. Never writes partitions.
//!
//!   odin_diag recover   – drain, close a half-finished PIT transfer and session
//!   odin_diag pit       – handshake, begin session, device info, PIT dump, end session
use std::time::{Duration, Instant};

use dc_core::{DeviceMode, Transport};
use dc_samsung::protocol::{self as p, Request, Response};
use dc_samsung::OdinSession;

fn t0() -> f32 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f32()
}

fn drain(t: &mut dyn Transport) {
    let mut buf = [0u8; 1024];
    loop {
        match t.read(&mut buf, Duration::from_millis(500)) {
            Ok(n) => eprintln!("[{:6.2}] drain {n} bytes {:02x?}", t0(), &buf[..n.min(32)]),
            Err(e) => {
                eprintln!("[{:6.2}] drain done ({e})", t0());
                return;
            }
        }
    }
}

fn raw_req(t: &mut dyn Transport, kind: i32, sub: i32, params: &[i32]) {
    let r = Request::with_params(kind, sub, params);
    eprintln!("[{:6.2}] → {kind:#x}/{sub} {params:?}: write {:?}", t0(), t.write(&r.encode(), Duration::from_secs(5)));
    let mut buf = [0u8; 1024];
    match t.read(&mut buf, Duration::from_secs(5)) {
        Ok(n) => eprintln!("[{:6.2}] ← {n} bytes {:02x?} {:?}", t0(), &buf[..n.min(32)], Response::decode(&buf[..n])),
        Err(e) => eprintln!("[{:6.2}] ← {e}", t0()),
    }
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("dc_samsung=trace")).init();
    let mode = std::env::args().nth(1).unwrap_or_else(|| "pit".into());
    let dev = dc_usb::scan().into_iter().find(|d| d.mode == DeviceMode::SamsungDownload).expect("no download-mode device");
    eprintln!("[{:6.2}] device {}", t0(), dev.summary());
    let mut t = dc_usb::open_device(&dev).expect("open");

    if mode == "reboot" {
        raw_req(&mut *t, p::kind::CLOSE, p::close::REBOOT, &[]);
        return;
    }
    if mode == "reboot-download" {
        raw_req(&mut *t, p::kind::CLOSE, p::close::REBOOT_TO_DOWNLOAD, &[]);
        return;
    }
    if mode == "recover" {
        drain(&mut *t);
        raw_req(&mut *t, p::kind::PIT, p::pit::END, &[]);
        drain(&mut *t);
        raw_req(&mut *t, p::kind::CLOSE, p::close::END_SESSION, &[]);
        drain(&mut *t);
        return;
    }

    let mut s = OdinSession::new(t);
    s.timeouts.reply = Duration::from_secs(10);
    s.timeouts.handshake = Duration::from_secs(5);
    let step = |name: &str| eprintln!("[{:6.2}] == {name}", t0());
    if mode == "resume" {
        step("resume (no handshake)");
    } else {
        step("handshake");
        s.handshake().expect("handshake");
    }
    step("begin session");
    let info = s.begin_session(None).expect("begin");
    eprintln!("    {info:?} part_size={}", s.part_size);
    if info.protocol_version >= 4 {
        step("device info");
        match s.device_info() {
            Ok(di) => eprintln!("    strings={:?} model={:?}", di.strings(), di.model()),
            Err(e) => eprintln!("    device info failed: {e}"),
        }
    }
    step("pit dump");
    let pit = s.dump_pit();
    match &pit {
        Ok(raw) => {
            std::fs::write("a505f.pit", raw).unwrap();
            match dc_samsung::Pit::parse(raw) {
                Ok(pit) => {
                    eprintln!("    {} entries, cpu {:?}", pit.entries.len(), pit.cpu_bl_id);
                    for e in &pit.entries {
                        eprintln!("    {:>3} {:<16} {:<20} dev={} bin={}", e.identifier, e.partition_name, e.flash_filename, e.device_type, e.binary_type);
                    }
                }
                Err(e) => eprintln!("    parse failed: {e}"),
            }
        }
        Err(e) => eprintln!("    pit failed: {e}"),
    }
    // Odin sends close + reboot back-to-back; after a bare close the
    // bootloader stops reading until it is power-cycled.
    step("end session + reboot to download");
    eprintln!("    back in download mode: {:?}", s.close_and_reboot(true));
}
