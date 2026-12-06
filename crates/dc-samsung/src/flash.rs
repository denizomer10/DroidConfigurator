//! The complete Odin flashing job.
//!
//! Order follows Odin3 v3.14.4's log strings:
//!
//! 1. `File analysis..`        – read tar headers, LZ4 sizes
//! 2. `Check MD5..`            – verify every `.tar.md5` (abort on mismatch)
//! 3. `SetupConnection..`      – `ODIN`/`LOKE`, begin session, part size
//! 4. device info (proto ≥ 4)  – model name for the UI
//! 5. `Total Binary size`      – `0x64/2`
//! 6. `Erase...`               – optional NAND erase
//! 7. `Set PIT file..`         – optional re-partition
//! 8. `Get PIT for mapping..`  – PIT dump; tar entries → partition ids
//! 9. `Firmware update start..`– stream every mapped entry
//! 10. `RQT_CLOSE !!`          – end session, then reboot only if *all* steps succeeded

use std::io::Read;

use dc_core::{CancelToken, Event, EventSink, Level, Transport};

use crate::error::{OdinError, Result};
use crate::firmware::FirmwareSet;
use crate::pit::Pit;
use crate::session::OdinSession;

#[derive(Debug, Clone)]
pub struct FlashOptions {
    pub auto_reboot: bool,
    pub re_partition: bool,
    pub nand_erase: bool,
    pub verify_md5: bool,
    /// After flashing, reboot back into download mode instead of the OS.
    pub reboot_to_download: bool,
    /// Part size to negotiate (≥ 128 KiB), default 1 MiB.
    pub part_size: Option<u32>,
    /// PIT to use for re-partition instead of the one in the CSC.
    pub pit_override: Option<Vec<u8>>,
    /// Partitions to zero-fill before writing images ("deep clean").
    /// Protected partitions are refused.
    pub wipe_partitions: Vec<String>,
}

impl Default for FlashOptions {
    fn default() -> Self {
        Self {
            auto_reboot: true,
            re_partition: false,
            nand_erase: false,
            verify_md5: true,
            reboot_to_download: false,
            part_size: None,
            pit_override: None,
            wipe_partitions: Vec::new(),
        }
    }
}

fn log(sink: &dyn EventSink, level: Level, msg: impl Into<String>) {
    let msg = msg.into();
    log::info!("{msg}");
    sink.emit(Event::Log(level, msg));
}

/// Step 2 on its own: verify MD5 of every file (usable before a device is attached).
pub fn verify_files(fw: &FirmwareSet, sink: &dyn EventSink, cancel: &CancelToken) -> Result<()> {
    sink.emit(Event::Stage("Check MD5".into()));
    let total = fw.total_tar_bytes();
    let mut done = 0u64;
    for f in &fw.files {
        log(sink, Level::Info, format!("<MD5> {}", f.file_name()));
        let checked = f.verify_md5(cancel, &mut |n| {
            done += n;
            sink.emit(Event::Progress { done, total });
        })?;
        if !checked {
            log(sink, Level::Warn, format!("{} has no MD5 trailer – skipped", f.file_name()));
            done += f.tar_len;
        }
    }
    log(sink, Level::Success, "MD5 check passed");
    Ok(())
}

/// One image to write.
#[derive(Debug, Clone)]
pub struct PlanItem {
    /// Index into `FirmwareSet::files`.
    pub file: usize,
    pub entry: crate::firmware::TarEntry,
    pub partition: crate::pit::PitEntry,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkipReason {
    /// HOME_CSC update: image not in `download-list.txt` (keeps user data).
    NotInDownloadList,
    /// No PIT partition has this flash file name (Odin: "Unassigned file").
    NotInPit,
}

#[derive(Debug, Clone, Default)]
pub struct Plan {
    pub items: Vec<PlanItem>,
    pub skipped: Vec<(usize, crate::firmware::TarEntry, SkipReason)>,
    /// `Some` when a HOME_CSC download-list restricts what is written.
    pub download_list: Option<usize>,
}

impl Plan {
    pub fn total_bytes(&self) -> u64 {
        self.items.iter().map(|i| i.entry.raw_size).sum()
    }
}

/// Decide what goes where. Used by [`run_flash`] and for dry runs, so a
/// preview always matches what is actually written.
pub fn build_plan(fw: &FirmwareSet, pit: &Pit) -> Result<Plan> {
    let list = fw.download_list()?;
    let mut plan = Plan { download_list: list.as_ref().map(|l| l.len()), ..Default::default() };
    for (fi, f) in fw.files.iter().enumerate() {
        for e in &f.entries {
            if e.is_pit() || e.name.starts_with("meta-data/") {
                continue;
            }
            if list.as_ref().is_some_and(|l| !l.contains(&e.flash_name().to_ascii_lowercase())) {
                plan.skipped.push((fi, e.clone(), SkipReason::NotInDownloadList));
                continue;
            }
            match pit.find_by_filename(&e.name) {
                Some(part) => plan.items.push(PlanItem { file: fi, entry: e.clone(), partition: part.clone() }),
                None => plan.skipped.push((fi, e.clone(), SkipReason::NotInPit)),
            }
        }
    }
    Ok(plan)
}

/// Run the full job on an already opened transport.
pub fn run_flash<T: Transport>(
    transport: T,
    fw: &FirmwareSet,
    opts: &FlashOptions,
    sink: &dyn EventSink,
    cancel: &CancelToken,
) -> Result<()> {
    let result = run_inner(transport, fw, opts, sink, cancel);
    match &result {
        Ok(()) => sink.emit(Event::Finished { ok: true, message: "PASS".into() }),
        Err(e) => {
            log(sink, Level::Error, format!("FAIL! {e}"));
            sink.emit(Event::Finished { ok: false, message: e.to_string() });
        }
    }
    result
}

fn run_inner<T: Transport>(
    transport: T,
    fw: &FirmwareSet,
    opts: &FlashOptions,
    sink: &dyn EventSink,
    cancel: &CancelToken,
) -> Result<()> {
    // 1. analysis
    sink.emit(Event::Stage("File analysis".into()));
    for f in &fw.files {
        let slot = f.slot.map_or("?", |s| s.label());
        log(sink, Level::Info, format!("[{slot}] {} – {} entries", f.file_name(), f.entries.len()));
    }

    if let Some(bad) = opts.wipe_partitions.iter().find(|n| crate::pit::is_protected(n)) {
        return Err(OdinError::Firmware(format!("refusing to wipe protected partition {bad}")));
    }

    // 2. MD5
    if opts.verify_md5 {
        verify_files(fw, sink, cancel)?;
    }
    if cancel.is_cancelled() {
        return Err(OdinError::Cancelled);
    }

    // 3. connection
    sink.emit(Event::Stage("SetupConnection".into()));
    let mut s = OdinSession::new(transport);
    s.handshake()?;
    let info = s.begin_session(opts.part_size)?;
    log(
        sink,
        Level::Info,
        format!(
            "Odin engine v{} (part {} KiB{})",
            info.protocol_version,
            s.part_size / 1024,
            if info.supports_compressed { ", LZ4 capable" } else { "" }
        ),
    );

    // 4. device info
    if info.protocol_version >= 4 {
        match s.device_info() {
            Ok(di) => {
                if let Some(model) = di.model() {
                    log(sink, Level::Info, format!("Device: {model}"));
                    sink.emit(Event::DeviceName(model));
                }
            }
            Err(e) => log(sink, Level::Warn, format!("device info unavailable: {e}")),
        }
    }

    // Which entries are images to write: not the PIT, not meta-data, and – for
    // a HOME_CSC update – only what its download-list names (keeps user data).
    let keep_list = fw.download_list()?;
    if let Some(list) = &keep_list {
        log(sink, Level::Info, format!("HOME_CSC: user data is kept, only {} listed images are written", list.len()));
    }
    let wanted = |e: &crate::firmware::TarEntry| {
        !e.is_pit()
            && !e.name.starts_with("meta-data/")
            && keep_list.as_ref().is_none_or(|l| l.contains(&e.flash_name().to_ascii_lowercase()))
    };

    // 5. total size
    let total: u64 = fw.files.iter().flat_map(|f| &f.entries).filter(|e| wanted(e)).map(|e| e.raw_size).sum();
    s.set_total_bytes(total)?;
    log(sink, Level::Info, format!("Total Binary size: {} M", total / (1024 * 1024)));

    // 6. erase
    if opts.nand_erase {
        sink.emit(Event::Stage("Erase".into()));
        log(sink, Level::Warn, "NAND erase – user data will be wiped");
        s.erase_userdata()?;
    }

    // 7. re-partition
    if opts.re_partition {
        sink.emit(Event::Stage("Set PIT".into()));
        let pit_bytes = match &opts.pit_override {
            Some(p) => p.clone(),
            None => {
                let (f, e) = fw
                    .find_pit()
                    .ok_or_else(|| OdinError::Pit("re-partition requested but no .pit file in the package".into()))?;
                f.read_entry(e)?
            }
        };
        Pit::parse(&pit_bytes)?; // never send something that is not a PIT
        s.flash_pit(&pit_bytes)?;
        log(sink, Level::Info, "PIT written");
    }

    // 8. mapping
    sink.emit(Event::Stage("Get PIT for mapping".into()));
    let pit = Pit::parse(&s.dump_pit()?)?;
    log(sink, Level::Info, format!("PIT: {} partitions ({})", pit.entries.len(), pit.cpu_bl_id));

    // 9. write
    let plan = build_plan(fw, &pit)?;
    for (_, e, why) in &plan.skipped {
        match why {
            SkipReason::NotInDownloadList => {
                log(sink, Level::Info, format!("{}: not in HOME_CSC download-list – skipped", e.flash_name()))
            }
            SkipReason::NotInPit => log(sink, Level::Warn, format!("Unassigned file: {} (not in PIT) – skipped", e.name)),
        }
    }
    let wipes: Vec<crate::pit::PitEntry> = opts
        .wipe_partitions
        .iter()
        .map(|n| pit.find_by_name(n).cloned().ok_or_else(|| OdinError::Pit(format!("no partition {n} to wipe"))))
        .collect::<Result<Vec<_>>>()?
        .into_iter()
        // The bootloader looks the target up by its PIT file name; a partition
        // without one is refused ("pit_flash_binary: no filename exist") and the
        // download session crashes on the next file.
        .filter(|w| {
            let ok = !w.flash_filename.is_empty();
            if !ok {
                log(sink, Level::Warn, format!("{}: no file name in PIT, the bootloader cannot write it – wipe skipped", w.partition_name));
            }
            ok
        })
        .collect();
    let wipe_total: u64 = wipes.iter().map(|w| w.size_bytes()).sum();
    let total = plan.total_bytes() + wipe_total;
    let mut done = 0u64;

    // 8b. deep clean: zero-fill leftover partitions
    for w in &wipes {
        sink.emit(Event::Stage(format!("Wipe {}", w.partition_name)));
        log(sink, Level::Info, format!("Wipe {} (id {}, {} KiB) with zeros", w.partition_name, w.identifier, w.size_bytes() / 1024));
        let mut zeros = std::io::repeat(0).take(w.size_bytes());
        s.flash_stream(&mut zeros, w.size_bytes(), w, cancel, &mut |n| {
            done += n;
            sink.emit(Event::Progress { done, total });
        })?;
    }

    sink.emit(Event::Stage("Firmware update start".into()));
    let mut written = 0usize;
    for item in &plan.items {
        let (e, part) = (&item.entry, &item.partition);
        sink.emit(Event::Stage(e.flash_name().to_owned()));
        log(sink, Level::Info, format!("{} → {} (id {})", e.flash_name(), part.partition_name, part.identifier));
        let mut reader = fw.files[item.file].open_entry(e)?;
        s.flash_stream(&mut reader, e.raw_size, part, cancel, &mut |n| {
            done += n;
            sink.emit(Event::Progress { done, total });
        })?;
        written += 1;
    }
    log(sink, Level::Success, format!("{written} images written, every part acknowledged by the device"));

    // 10. close
    sink.emit(Event::Stage("Close".into()));
    if opts.reboot_to_download {
        if s.close_and_reboot(true)? {
            log(sink, Level::Info, "Rebooting into download mode");
        } else {
            log(sink, Level::Warn, "Bootloader cannot reboot into download mode – rebooting normally");
        }
    } else if opts.auto_reboot {
        s.close_and_reboot(false)?;
        log(sink, Level::Info, "Rebooting");
    } else {
        // Without a reboot the bootloader stays deaf after the close; the
        // user has to power-cycle it (Odin behaves the same).
        s.end_session()?;
        log(sink, Level::Warn, "Not rebooting: restart the phone manually (Vol↓ + Power)");
    }
    log(sink, Level::Success, "All threads completed. (succeed 1 / failed 0)");
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::firmware::test_util::{lz4, make_tar};
    use crate::firmware::{FirmwareSet, TarFile};
    use crate::mock::MockDevice;
    use crate::pit::sample_pit;

    fn pattern(len: usize, seed: u32) -> Vec<u8> {
        (0..len as u32).map(|i| (i.wrapping_mul(2654435761).wrapping_add(seed) >> 13) as u8).collect()
    }

    struct Collect(Mutex<Vec<Event>>);
    impl EventSink for Collect {
        fn emit(&self, e: Event) {
            self.0.lock().unwrap().push(e);
        }
    }

    #[test]
    fn full_flash_against_mock_device() {
        let dir = tempfile::tempdir().unwrap();
        // boot spans several 1 MiB parts and has an unaligned tail;
        // super spans > 30 MiB so it needs two sequences.
        let boot = pattern(3 * 1024 * 1024 + 12345, 1);
        let sboot = pattern(700_000, 2);
        let sup = pattern(31 * 1024 * 1024 + 7, 3);
        let bl = make_tar(dir.path(), "BL_T.tar.md5", &[("sboot.bin.lz4", lz4(&sboot))], true);
        let ap = make_tar(
            dir.path(),
            "AP_T.tar.md5",
            &[("boot.img.lz4", lz4(&boot)), ("super.img", sup.clone()), ("meta-data/fota.zip", vec![9; 100])],
            true,
        );
        let fw = FirmwareSet::new(vec![TarFile::open(ap).unwrap(), TarFile::open(bl).unwrap()]);

        let dev = MockDevice::new(sample_pit());
        let state = dev.state();
        let sink = Collect(Mutex::new(Vec::new()));
        run_flash(dev, &fw, &FlashOptions::default(), &sink, &CancelToken::new()).unwrap();

        let st = state.lock().unwrap();
        assert_eq!(st.partitions[&20], boot, "boot.img");
        assert_eq!(st.partitions[&80], sboot, "sboot.bin");
        assert_eq!(st.partitions[&40], sup, "super.img");
        assert_eq!(st.partitions.len(), 3, "fota.zip is not in the PIT and must be skipped");
        assert_eq!(st.total_bytes, (boot.len() + sboot.len() + sup.len()) as u64);
        assert!(st.session_ended && st.rebooted);
        // super.img → two sequences, first is 30 MiB, aligned to 128 KiB
        let seqs: Vec<_> = st.requests.iter().filter(|r| r.0 == 0x66 && r.1 == 2).map(|r| r.2[0]).collect();
        assert!(seqs.contains(&(30 * 1024 * 1024)));

        let ev = sink.0.lock().unwrap();
        assert!(ev.contains(&Event::DeviceName("SM-S918B".into())));
        assert!(matches!(ev.last(), Some(Event::Finished { ok: true, .. })));
    }

    #[test]
    fn home_csc_download_list_protects_userdata() {
        let dir = tempfile::tempdir().unwrap();
        let ap = make_tar(dir.path(), "AP_T.tar.md5", &[("boot.img", pattern(5000, 7)), ("userdata.img", pattern(9000, 8))], true);
        let home = make_tar(
            dir.path(),
            "HOME_CSC_T.tar.md5",
            &[("cache.img", pattern(300, 9)), ("meta-data/download-list.txt", b"boot.img\ncache.img\n".to_vec())],
            true,
        );
        let fw = FirmwareSet::new(vec![TarFile::open(ap).unwrap(), TarFile::open(home).unwrap()]);
        let mut pit = sample_pit();
        pit.entries.push(crate::pit::PitEntry { device_type: 8, identifier: 70, partition_name: "USERDATA".into(), flash_filename: "userdata.img".into(), ..Default::default() });
        pit.entries.push(crate::pit::PitEntry { device_type: 8, identifier: 43, partition_name: "CACHE".into(), flash_filename: "cache.img".into(), ..Default::default() });
        let dev = MockDevice::new(pit);
        let state = dev.state();
        run_flash(dev, &fw, &FlashOptions::default(), &dc_core::progress::NullSink, &CancelToken::new()).unwrap();
        let st = state.lock().unwrap();
        assert!(st.partitions.contains_key(&20) && st.partitions.contains_key(&43));
        assert!(!st.partitions.contains_key(&70), "userdata.img must not be written with HOME_CSC");
        assert_eq!(st.total_bytes, 5300);
    }

    #[test]
    fn reboot_to_download_falls_back_to_normal_reboot() {
        let dir = tempfile::tempdir().unwrap();
        let ap = make_tar(dir.path(), "AP_T.tar.md5", &[("boot.img", pattern(5000, 10))], true);
        let fw = FirmwareSet::new(vec![TarFile::open(ap).unwrap()]);
        let mut dev = MockDevice::new(sample_pit());
        dev.supports_reboot_to_download = false;
        let state = dev.state();
        let opts = FlashOptions { reboot_to_download: true, ..Default::default() };
        run_flash(dev, &fw, &opts, &dc_core::progress::NullSink, &CancelToken::new()).unwrap();
        let st = state.lock().unwrap();
        assert!(st.rebooted && !st.rebooted_to_download);
    }

    #[test]
    fn deep_clean_zero_fills_and_refuses_protected() {
        let dir = tempfile::tempdir().unwrap();
        let ap = make_tar(dir.path(), "AP_T.tar.md5", &[("boot.img", pattern(5000, 11))], true);
        let fw = FirmwareSet::new(vec![TarFile::open(ap).unwrap()]);
        let mut pit = sample_pit();
        pit.entries.push(crate::pit::PitEntry { device_type: 8, identifier: 19, partition_name: "MISC".into(), flash_filename: "misc.bin".into(), block_count: 256, ..Default::default() });
        pit.entries.push(crate::pit::PitEntry { device_type: 8, identifier: 18, partition_name: "PARTX".into(), block_count: 128, ..Default::default() });
        let dev = MockDevice::new(pit.clone());
        let state = dev.state();
        let opts = FlashOptions { wipe_partitions: vec!["MISC".into(), "PARTX".into()], ..Default::default() };
        run_flash(dev, &fw, &opts, &dc_core::progress::NullSink, &CancelToken::new()).unwrap();
        let st = state.lock().unwrap();
        assert_eq!(st.partitions[&19], vec![0u8; 1024 * 1024]);
        assert!(!st.partitions.contains_key(&18), "a partition without a PIT file name must not be written");
        assert!(st.partitions.contains_key(&20));
        drop(st);

        let dev = MockDevice::new(pit);
        let state = dev.state();
        let opts = FlashOptions { wipe_partitions: vec!["efs".into()], ..Default::default() };
        let r = run_flash(dev, &fw, &opts, &dc_core::progress::NullSink, &CancelToken::new());
        assert!(r.is_err());
        assert!(state.lock().unwrap().requests.is_empty(), "nothing may reach the device");
    }

    #[test]
    fn device_rejection_aborts_and_does_not_reboot() {
        let dir = tempfile::tempdir().unwrap();
        let ap = make_tar(dir.path(), "AP_T.tar.md5", &[("boot.img", pattern(5000, 4))], true);
        let fw = FirmwareSet::new(vec![TarFile::open(ap).unwrap()]);
        let mut dev = MockDevice::new(sample_pit());
        dev.fail_partition = Some(20);
        let state = dev.state();
        let err = run_flash(dev, &fw, &FlashOptions::default(), &dc_core::progress::NullSink, &CancelToken::new());
        assert!(matches!(err, Err(OdinError::Rejected { kind: 0x66, sub: 3, .. })));
        assert!(!state.lock().unwrap().rebooted);
    }

    #[test]
    fn md5_failure_never_touches_device() {
        let dir = tempfile::tempdir().unwrap();
        let ap = make_tar(dir.path(), "AP_T.tar.md5", &[("boot.img", pattern(5000, 5))], true);
        let mut bytes = std::fs::read(&ap).unwrap();
        bytes[600] ^= 1;
        std::fs::write(&ap, bytes).unwrap();
        let fw = FirmwareSet::new(vec![TarFile::open(ap).unwrap()]);
        let dev = MockDevice::new(sample_pit());
        let state = dev.state();
        let err = run_flash(dev, &fw, &FlashOptions::default(), &dc_core::progress::NullSink, &CancelToken::new());
        assert!(matches!(err, Err(OdinError::Md5Mismatch { .. })));
        assert!(state.lock().unwrap().requests.is_empty());
    }

    #[test]
    fn repartition_and_erase() {
        let dir = tempfile::tempdir().unwrap();
        let pit_bytes = sample_pit().to_bytes();
        let csc = make_tar(dir.path(), "CSC_T.tar.md5", &[("S918B.pit", pit_bytes.clone()), ("recovery.img", pattern(4096, 6))], true);
        let fw = FirmwareSet::new(vec![TarFile::open(csc).unwrap()]);
        let dev = MockDevice::new(sample_pit());
        let state = dev.state();
        let opts = FlashOptions { re_partition: true, nand_erase: true, auto_reboot: false, ..Default::default() };
        run_flash(dev, &fw, &opts, &dc_core::progress::NullSink, &CancelToken::new()).unwrap();
        let st = state.lock().unwrap();
        assert_eq!(st.new_pit.as_deref(), Some(pit_bytes.as_slice()));
        assert!(st.erased);
        assert!(!st.rebooted);
        assert_eq!(st.partitions[&21].len(), 4096);
    }
}
