//! Diagnostic: try the Odin handshake with several host behaviours.
//! Read-only: only sends "ODIN" and reads the reply.
use std::time::Duration;

use nusb::transfer::{Buffer, Bulk, ControlOut, ControlType, In, Out, Recipient};
use nusb::MaybeFuture;

fn main() {
    let variant = std::env::args().nth(1).unwrap_or_else(|| "plain".into());
    let info = nusb::list_devices().wait().unwrap().find(|d| d.vendor_id() == 0x04e8).expect("no samsung");
    let dev = info.open().wait().unwrap();
    let _ctrl = dev.detach_and_claim_interface(0).wait();
    let intf = dev.detach_and_claim_interface(1).wait().unwrap();
    let mut ep_in = intf.endpoint::<Bulk, In>(0x81).unwrap();
    let mut ep_out = intf.endpoint::<Bulk, Out>(0x02).unwrap();
    println!("mps in={} out={}", ep_in.max_packet_size(), ep_out.max_packet_size());

    if variant == "clear" {
        println!("clear halt: {:?} {:?}", ep_in.clear_halt().wait(), ep_out.clear_halt().wait());
    }
    if variant == "cdc" {
        // SET_LINE_CODING 115200 8N1, then SET_CONTROL_LINE_STATE DTR|RTS (what usbser/cdc_acm send on open)
        let lc = [0x00, 0xc2, 0x01, 0x00, 0, 0, 8];
        let r1 = dev.control_out(ControlOut { control_type: ControlType::Class, recipient: Recipient::Interface, request: 0x20, value: 0, index: 0, data: &lc }, Duration::from_secs(2)).wait();
        let r2 = dev.control_out(ControlOut { control_type: ControlType::Class, recipient: Recipient::Interface, request: 0x22, value: 3, index: 0, data: &[] }, Duration::from_secs(2)).wait();
        println!("line coding {r1:?}, line state {r2:?}");
    }

    // drain anything stale first (short timeout)
    let c = ep_in.transfer_blocking(Buffer::new(512), Duration::from_millis(300));
    println!("drain: {:?} {} bytes {:02x?}", c.status, c.actual_len, &c.buffer[..c.actual_len.min(16)]);

    let mut b = ep_out.allocate(4);
    b.extend_from_slice(b"ODIN");
    let c = ep_out.transfer_blocking(b, Duration::from_secs(5));
    println!("write ODIN: {:?} {}", c.status, c.actual_len);
    let c = ep_in.transfer_blocking(Buffer::new(512), Duration::from_secs(10));
    println!("read: {:?} {} bytes {:?}", c.status, c.actual_len, String::from_utf8_lossy(&c.buffer[..c.actual_len]));
}
