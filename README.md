<div align="center">

# DroidConfigurator

**One tool to flash, recover and reinstall Samsung, Google Pixel and Xiaomi phones.**

Written in Rust with a [Slint](https://slint.dev) UI · Linux · macOS · Windows

[![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)
[![Rust 2024](https://img.shields.io/badge/rust-2024%20edition-orange.svg)](https://www.rust-lang.org)
[![Made with Slint](https://img.shields.io/badge/UI-Made%20with%20Slint-2379F4.svg)](https://slint.dev)
![Status: early development](https://img.shields.io/badge/status-early%20development-yellow.svg)

[Türkçe README](README.tr.md) · [Odin protocol notes](docs/odin-protocol.md)

</div>

---

DroidConfigurator replaces a drawer full of vendor tools (Odin, fastboot, the various EDL utilities) with one program.

Plug a phone in and DroidConfigurator does the rest:
- It detects the vendor and the mode the phone is in.
- It opens the matching tab and shows the device name.
- It verifies every file before a single byte is sent.
- It reboots the phone only after the device has acknowledged every write.

> [!WARNING]
> Flashing firmware can erase your data and, done wrong, leave a phone unusable. DroidConfigurator refuses the most dangerous operations, but you use it at your own risk.

## Features

**Samsung (Download mode), working and tested on real hardware**
- **Odin protocol:** an implementation of the Odin/LOKE download protocol written from scratch, without any Samsung code or DLLs.
- **One-click install:** pick a firmware `.zip`, folder or `.tar.md5`. BL, AP, CP and CSC are assigned automatically.
- **Choice of CSC:** the default is a clean install with `CSC`. `HOME_CSC` keeps user data and honours its `download-list.txt` exactly like Odin does.
- **Verification first:** MD5 of every package is checked before connecting, and LZ4 images are decompressed while streaming.
- **PIT handling:** dump, parse and write (Re-Partition). Files are mapped to partitions by the PIT, and unknown files are skipped.
- **Advanced mode:** manual slots (BL / AP / CP / CSC / USERDATA), a custom PIT, NAND erase and a guarded "deep clean".
- **Safety rails:** the bootloader chain, EFS (IMEI) and the partitions holding the OEM-lock state can never be wiped.
- **Automatic reboot:** the phone restarts only after the bootloader has confirmed the last file.

**Everything else**
- **Automatic detection:** hotplug detection of Samsung, Pixel and Xiaomi phones in ADB, fastboot, download, EDL (Qualcomm 9008) and MediaTek preloader modes.
- **USB permissions:** set up with one click through the system's own password prompt (polkit/pkexec on Linux, UAC on Windows, the administrator prompt on macOS).
- **Pure Rust USB:** uses [`nusb`](https://crates.io/crates/nusb), so libusb is not needed.
- **Built-in virtual Samsung phone:** for testing the whole flash flow without hardware.

## Status

| Module | State |
|---|---|
| Samsung Download mode (Odin) | ✅ Works, tested on Galaxy A50 (SM-A505F) |
| Automatic detection and tab switching | ✅ Samsung, Pixel and Xiaomi (USB VID/PID) |
| One-file (zip) automatic install | ✅ |
| Advanced mode: manual slots, PIT, Re-Partition, NAND erase | ✅ |
| Linux | ✅ Tested |
| macOS / Windows | 🧪 Builds; not yet tested on real devices |
| Google Pixel: fastboot, A/B slot selection | ⏳ Planned |
| Xiaomi: fastboot, EDL | ⏳ Planned |
| Samsung compressed (LZ4) transfer `0x66/5-7` | ⏳ Planned (images are decompressed on the host today) |

## Architecture

The project is a Cargo workspace. Each vendor is its own crate behind a common trait, so a new vendor never touches the others.

```
crates/
  dc-core      device model, VID/PID detection table, Transport, progress and cancel, VendorBackend trait
  dc-usb       USB enumeration, hotplug watcher, bulk transport (nusb); serial fallback on Windows and macOS
  dc-setup     USB permissions and elevation (udev via polkit, UAC, macOS admin prompt)
  dc-samsung   Odin/LOKE protocol, PIT, .tar.md5 / .zip packages, LZ4, MD5, flash engine, virtual device
  dc-cli       `dcflash`, the command-line front end
app/           Slint desktop application (Samsung / Pixel / Xiaomi tabs)
docs/          protocol notes from reverse engineering
packaging/     Linux udev rules
```

To add a vendor:
1. Implement `dc_core::VendorBackend` in a new crate.
2. Add its USB IDs to `dc-core/src/detect.rs`.
3. Add a tab to the UI.

## Getting started

### Build

You need a recent stable Rust toolchain (edition 2024).

**Debian / Ubuntu**
```bash
sudo apt install pkg-config libfontconfig-dev
```
```bash
git clone https://github.com/denizomer10/DroidConfigurator.git
```
```bash
cd DroidConfigurator && cargo build --release
```

**macOS and Windows:** `cargo build --release` needs no extra packages.

On Windows, Samsung's own driver exposes the phone as a COM port, and DroidConfigurator can use that port. For raw USB access, bind WinUSB to the device in Download mode instead (for example with Zadig).

### USB access on Linux

The desktop app and `dcflash` offer to install the udev rule themselves and ask for your password through polkit. To do it by hand:

```bash
sudo cp packaging/linux/51-droidconfigurator.rules /etc/udev/rules.d/ && sudo udevadm control --reload && sudo udevadm trigger
```

The rule also tells ModemManager to leave phones in Download mode alone. Its AT probes otherwise make the bootloader stop responding.

### Desktop app

```bash
cargo run --release -p droidconfigurator
```

### Command line

| Command | What it does |
|---|---|
| `dcflash detect` | Lists connected phones and the mode each one is in |
| `dcflash setup` | Installs USB permissions (asks for your password) |
| `dcflash verify firmware.zip` | Checks MD5 without touching the phone |
| `dcflash plan --pit device.pit firmware.zip` | Dry run: which image goes to which partition |
| `dcflash flash firmware.zip` | Clean install with CSC, then reboot |
| `dcflash flash --keep-data firmware.zip` | Update with HOME_CSC and keep user data |
| `dcflash flash --simulate firmware.zip` | Flashes the built-in virtual phone |
| `dcflash pit -o device.pit` | Dumps the phone's partition table |

`flash` also accepts:
- `--no-reboot`: stay in Download mode after flashing.
- `--reboot-download`: reboot back into Download mode.
- `--repartition`: write the PIT first.
- `--erase`: NAND erase.
- `--deep-clean`: zero the leftover-state partitions MISC and DQMDBG.
- `--pit FILE`: use this PIT instead of the one in the firmware.
- `--bl / --ap / --cp / --csc / --home-csc / --userdata FILE`: assign each slot by hand.

Run `dcflash --help` for the full list.

## Safety

- MD5 is verified before connecting. On a mismatch nothing is sent to the device.
- Every data chunk must be acknowledged. Any error stops the flash, and the phone is **not** rebooted into a half-written system.
- A PIT is parsed before it is written. An invalid PIT is never sent.
- **Protected partitions can never be wiped:**
  - the bootloader chain (`BOOTLOADER`, `ECT`, `ACPM`, `UL_KEYS` and others)
  - `EFS` / `SEC_EFS` (IMEI and radio calibration)
  - `PARAM`
  - `PERSISTENT`, `KEYREFUGE` and `KEYDATA` (OEM lock / FRP state)

  A request naming one of them is refused before the phone is contacted.
- Partitions with no file name in the device's PIT are never written. The bootloader rejects them and the session would crash.
- Re-Partition, NAND erase and deep clean are only available in Advanced mode.

## Testing

```bash
cargo test --workspace
```

The Samsung flow is tested end to end against an in-memory phone that speaks the real protocol. The tests cover:
- LZ4 images
- splitting into 30 MiB sequences
- unaligned final chunks
- files the PIT does not know
- MD5 corruption
- device rejection
- Re-Partition
- the `HOME_CSC` data-keeping rule
- refusal of protected partitions

### Tested devices

| Device | Firmware | Result |
|---|---|---|
| Galaxy A50 (SM-A505F, Exynos 9610) | A505FDDS9CWA1 (Android 11) | ✅ Recovered a phone that would not boot. Full flash; it now boots, and recovery and the charging animation work |

Reports from other devices are very welcome. Please open an issue with the model, the firmware and the `dcflash` log.

## Contributing

Issues and pull requests are welcome.
- Run `cargo test --workspace` before submitting.
- Keep vendor-specific code inside its own crate.
- For protocol changes, update [docs/odin-protocol.md](docs/odin-protocol.md) as well.

## Legal

The Odin protocol support was written from scratch from protocol observation and binary analysis, for interoperability only. No Samsung code is included or distributed.

Samsung, Galaxy and Odin are trademarks of Samsung Electronics. Google and Pixel are trademarks of Google LLC. Xiaomi is a trademark of Xiaomi Inc. This project is not affiliated with, endorsed by or sponsored by any of them.

## License

DroidConfigurator is licensed under the [Apache License, Version 2.0](LICENSE).

Unless you explicitly state otherwise, any contribution you submit for inclusion in this project is licensed under Apache-2.0 as well, without any additional terms or conditions.

The desktop app uses [Slint](https://slint.dev) under the Slint Royalty-free Desktop, Mobile and Web Applications License.
