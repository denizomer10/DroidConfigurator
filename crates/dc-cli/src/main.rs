//! `dcflash` – command line front-end of DroidConfigurator.
//!
//! ```text
//! dcflash detect
//! dcflash verify  <package.zip | folder | file.tar.md5>
//! dcflash flash   [options] <package>              automatic slot detection
//! dcflash flash   [options] --bl F --ap F --cp F --csc F [--userdata F]
//! dcflash pit     [--simulate] [-o out.pit]        dump & print the device PIT
//!
//! options: --simulate  --no-reboot  --reboot-download  --repartition
//!          --erase  --full-csc  --no-md5  --pit FILE
//! ```

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{bail, Context, Result};
use dc_core::{CancelToken, DeviceMode, Event, Level, Transport};
use dc_samsung::firmware::{FirmwareSet, TarFile};
use dc_samsung::{FlashOptions, OdinSession, Pit};

fn usage() -> ! {
    eprintln!("{}", include_str!("usage.txt"));
    std::process::exit(2)
}

#[derive(Default)]
struct Args {
    cmd: String,
    positional: Vec<String>,
    simulate: bool,
    no_reboot: bool,
    reboot_download: bool,
    repartition: bool,
    erase: bool,
    full_csc: bool,
    keep_data: bool,
    no_md5: bool,
    deep_clean: bool,
    wipe: Vec<String>,
    pit: Option<PathBuf>,
    out: Option<PathBuf>,
    slots: Vec<(String, PathBuf)>,
}

fn parse_args() -> Args {
    let mut it = std::env::args().skip(1);
    let mut a = Args { cmd: it.next().unwrap_or_else(|| usage()), ..Default::default() };
    if matches!(a.cmd.as_str(), "-h" | "--help" | "help") {
        usage();
    }
    while let Some(arg) = it.next() {
        let mut val = || PathBuf::from(it.next().unwrap_or_else(|| usage()));
        match arg.as_str() {
            "--simulate" => a.simulate = true,
            "--no-reboot" => a.no_reboot = true,
            "--reboot-download" => a.reboot_download = true,
            "--repartition" => a.repartition = true,
            "--erase" => a.erase = true,
            "--full-csc" => a.full_csc = true,
            "--keep-data" => a.keep_data = true,
            "--no-md5" => a.no_md5 = true,
            "--deep-clean" => a.deep_clean = true,
            "--wipe" => a.wipe.push(val().to_string_lossy().into_owned()),
            "--pit" => a.pit = Some(val()),
            "-o" => a.out = Some(val()),
            "--bl" | "--ap" | "--cp" | "--csc" | "--home-csc" | "--userdata" => a.slots.push((arg, val())),
            "-h" | "--help" => usage(),
            s if s.starts_with('-') => usage(),
            s => a.positional.push(s.to_owned()),
        }
    }
    a
}

fn printer() -> impl Fn(Event) + Send + Sync {
    let last_pct = AtomicU64::new(u64::MAX);
    move |e| match e {
        Event::Log(level, msg) => {
            let tag = match level {
                Level::Info => "   ",
                Level::Warn => "[!]",
                Level::Error => "[x]",
                Level::Success => "[✓]",
            };
            eprintln!("{tag} {msg}");
        }
        Event::Stage(s) => eprintln!("==> {s}"),
        Event::Progress { done, total } if total > 0 => {
            let pct = done * 100 / total;
            if last_pct.swap(pct, Ordering::Relaxed) != pct && pct % 5 == 0 {
                eprintln!("    {pct:3}%  ({} / {} MiB)", done >> 20, total >> 20);
            }
        }
        Event::DeviceName(n) => eprintln!("    device: {n}"),
        Event::Finished { ok, message } => eprintln!("{} {message}", if ok { "PASS:" } else { "FAIL:" }),
        _ => {}
    }
}

fn load_firmware(a: &Args) -> Result<FirmwareSet> {
    if !a.slots.is_empty() {
        let files = a
            .slots
            .iter()
            .map(|(_, p)| TarFile::open(p).with_context(|| p.display().to_string()))
            .collect::<Result<Vec<_>>>()?;
        return Ok(FirmwareSet::new(files));
    }
    let pkg = a.positional.first().context("no firmware given")?;
    Ok(FirmwareSet::from_package(pkg, a.full_csc || !a.keep_data)?)
}

/// Real device or the in-memory simulator.
fn open_transport(simulate: bool) -> Result<Box<dyn Transport>> {
    if simulate {
        eprintln!("    (simulated SM-S918B, nothing is written to real hardware)");
        return Ok(Box::new(dc_samsung::mock::MockDevice::new(demo_pit())));
    }
    let dev = dc_usb::scan()
        .into_iter()
        .find(|d| d.mode == DeviceMode::SamsungDownload)
        .context("no Samsung device in Download mode found (Vol↓ + Power + USB)")?;
    eprintln!("    using {}", dev.summary());
    match dc_usb::open_device(&dev) {
        Ok(t) => Ok(t),
        Err(e) if dc_usb::is_permission_error(&e) => {
            eprintln!("[!] no USB permission – asking for administrator rights to install the udev rule…");
            dc_setup::install_usb_access()?;
            eprintln!("[✓] USB access configured");
            // the rule applies to the re-triggered device node
            std::thread::sleep(std::time::Duration::from_millis(800));
            Ok(dc_usb::open_device(&dev)?)
        }
        Err(e) => Err(e.into()),
    }
}

fn demo_pit() -> Pit {
    use dc_samsung::PitEntry;
    let names = [
        (80, "BOTA0", "sboot.bin"), (20, "BOOT", "boot.img"), (21, "RECOVERY", "recovery.img"),
        (22, "VBMETA", "vbmeta.img"), (23, "DTBO", "dtbo.img"), (24, "VENDOR_BOOT", "vendor_boot.img"),
        (25, "INIT_BOOT", "init_boot.img"), (40, "SUPER", "super.img"), (41, "PRISM", "prism.img"),
        (42, "OPTICS", "optics.img"), (43, "CACHE", "cache.img"), (60, "RADIO", "modem.bin"),
        (70, "USERDATA", "userdata.img"),
    ];
    Pit {
        com_tar2: "COM_TAR2".into(),
        cpu_bl_id: "SIM".into(),
        lu_count: 6,
        entries: names
            .iter()
            .map(|(id, n, f)| PitEntry {
                device_type: 8,
                identifier: *id,
                partition_name: (*n).into(),
                flash_filename: (*f).into(),
                ..Default::default()
            })
            .collect(),
    }
}

fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let a = parse_args();
    let sink = printer();
    let cancel = CancelToken::new();

    match a.cmd.as_str() {
        "detect" => {
            let devs = dc_usb::scan();
            if devs.is_empty() {
                println!("no supported phone connected");
            }
            for d in devs {
                println!("{}", d.summary());
            }
        }
        "setup" => {
            if dc_setup::udev_rule_installed() {
                println!("USB access already configured");
            } else {
                dc_setup::install_usb_access()?;
                println!("USB access configured");
            }
        }
        "plan" => {
            // Dry run: what would be written where, against a saved PIT.
            let pit_path = a.pit.as_ref().context("plan needs --pit FILE (get one with: dcflash pit -o FILE)")?;
            let pit = Pit::parse(&std::fs::read(pit_path)?)?;
            let fw = load_firmware(&a)?;
            let plan = dc_samsung::build_plan(&fw, &pit)?;
            if let Some(n) = plan.download_list {
                println!("HOME_CSC: user data kept – download-list allows {n} images\n");
            }
            println!("{:<9} {:<20} {:>11} {:>11}  →  {:<14} {:>3}", "slot", "image", "stored", "written", "partition", "id");
            for it in &plan.items {
                let slot = fw.files[it.file].slot.map_or("?", |s| s.label());
                println!(
                    "{:<9} {:<20} {:>11} {:>11}  →  {:<14} {:>3}",
                    slot, it.entry.flash_name(), it.entry.stored_size, it.entry.raw_size,
                    it.partition.partition_name, it.partition.identifier
                );
            }
            println!();
            for (fi, e, why) in &plan.skipped {
                let slot = fw.files[*fi].slot.map_or("?", |s| s.label());
                println!("skip  {slot:<9} {:<20} {why:?}", e.flash_name());
            }
            println!("\n{} images, {:.2} GiB to write", plan.items.len(), plan.total_bytes() as f64 / (1u64 << 30) as f64);
        }
        "extract" => {
            // dcflash extract <file.tar.md5> <entry> -o <out>  (decompresses .lz4)
            let [tar, entry] = &a.positional[..] else { bail!("usage: extract <tar> <entry> -o <out>") };
            let out = a.out.as_ref().context("-o OUT required")?;
            let t = TarFile::open(tar)?;
            let e = t.entries.iter().find(|e| e.name == *entry || e.flash_name() == entry).context("no such entry")?;
            let mut r = t.open_entry(e)?;
            let n = std::io::copy(&mut r, &mut std::fs::File::create(out)?)?;
            println!("{} → {} ({n} bytes)", e.name, out.display());
        }
        "verify" => {
            let fw = load_firmware(&a)?;
            dc_samsung::verify_files(&fw, &sink, &cancel)?;
        }
        "flash" => {
            let fw = load_firmware(&a)?;
            let opts = FlashOptions {
                auto_reboot: !a.no_reboot,
                reboot_to_download: a.reboot_download,
                re_partition: a.repartition,
                nand_erase: a.erase,
                verify_md5: !a.no_md5,
                part_size: None,
                pit_override: a.pit.as_ref().map(std::fs::read).transpose()?,
                wipe_partitions: {
                    let mut w = a.wipe.clone();
                    if a.deep_clean {
                        w.extend(dc_samsung::pit::DEEP_CLEAN_PARTITIONS.iter().map(|s| s.to_string()));
                    }
                    w
                },
            };
            let t = open_transport(a.simulate)?;
            dc_samsung::run_flash(t, &fw, &opts, &sink, &cancel)?;
        }
        "pit" => {
            let mut s = OdinSession::new(open_transport(a.simulate)?);
            s.handshake()?;
            s.begin_session(None)?;
            let raw = s.dump_pit()?;
            // close + reboot must be back-to-back (Odin does the same); a bare
            // close leaves the bootloader deaf until it is power-cycled.
            s.close_and_reboot(true)?;
            let pit = Pit::parse(&raw)?;
            println!("{:<4} {:<18} {:<24} {:>4} {:>10}", "id", "partition", "flash file", "dev", "blocks");
            for e in &pit.entries {
                println!(
                    "{:<4} {:<18} {:<24} {:>4} {:>10}",
                    e.identifier, e.partition_name, e.flash_filename, e.device_type, e.block_count
                );
            }
            if let Some(out) = &a.out {
                std::fs::write(out, &raw)?;
                println!("saved to {}", out.display());
            }
        }
        _ => bail!("unknown command {:?}", a.cmd),
    }
    Ok(())
}
