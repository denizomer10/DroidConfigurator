//! DroidConfigurator desktop app (Slint).
//!
//! The UI thread only owns state and models; every slow operation (zip
//! extraction, MD5, USB transfer) runs on a worker thread and reports back
//! through `dc_core::Event`s marshalled with `upgrade_in_event_loop`.

#![cfg_attr(all(not(debug_assertions), target_os = "windows"), windows_subsystem = "windows")]

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use dc_core::{CancelToken, DetectedDevice, DeviceMode, Event, EventSink, Level, Vendor};
use dc_samsung::firmware::{peek_package, FirmwareSet, Slot, TarFile};
use dc_samsung::FlashOptions;
use slint::{Model, ModelRc, SharedString, VecModel, Weak};

slint::include_modules!();

const SLOTS: [Slot; 5] = [Slot::Bl, Slot::Ap, Slot::Cp, Slot::Csc, Slot::Userdata];

#[derive(Default)]
struct State {
    watcher: dc_usb::DeviceWatcher,
    device: Option<DetectedDevice>,
    package: Option<PathBuf>,
    slot_paths: [Option<PathBuf>; 5],
    slot_enabled: [bool; 5],
    pit: Option<PathBuf>,
    cancel: Option<CancelToken>,
    /// The permission dialog was already shown automatically this run.
    permission_prompted: bool,
}

// ------------------------------------------------------------------ helpers

fn level_code(l: Level) -> i32 {
    match l {
        Level::Info => 0,
        Level::Warn => 1,
        Level::Error => 2,
        Level::Success => 3,
    }
}

fn push_log(ui: &AppWindow, level: Level, text: impl Into<SharedString>) {
    let log = ui.get_log();
    if let Some(m) = log.as_any().downcast_ref::<VecModel<LogLine>>() {
        m.push(LogLine { text: text.into(), level: level_code(level) });
        // keep the list bounded
        while m.row_count() > 2000 {
            m.remove(0);
        }
    }
}

/// Event sink usable from any thread.
struct UiSink(Weak<AppWindow>);

impl EventSink for UiSink {
    fn emit(&self, event: Event) {
        let _ = self.0.upgrade_in_event_loop(move |ui| match event {
            Event::Log(level, msg) => push_log(&ui, level, msg),
            Event::Stage(s) => ui.set_stage(s.into()),
            Event::Progress { done, total } => {
                ui.set_progress(if total == 0 { 0.0 } else { (done as f64 / total as f64) as f32 })
            }
            Event::DeviceName(n) => ui.set_device_title(n.into()),
            Event::Finished { ok, message } => {
                ui.set_busy(false);
                ui.set_result(if ok { 2 } else { 3 });
                ui.set_stage(if ok { "Tamamlandı".into() } else { format!("Hata: {message}").into() });
                if ok {
                    ui.set_progress(1.0);
                }
            }
        });
    }
}

fn refresh_slots(ui: &AppWindow, st: &State) {
    let rows: Vec<SlotRow> = SLOTS
        .iter()
        .enumerate()
        .map(|(i, s)| SlotRow {
            label: s.label().into(),
            path: st.slot_paths[i].as_ref().map(|p| p.display().to_string()).unwrap_or_default().into(),
            enabled: st.slot_enabled[i],
        })
        .collect();
    ui.set_slots(ModelRc::new(VecModel::from(rows)));
    ui.set_pit_path(st.pit.as_ref().map(|p| p.display().to_string()).unwrap_or_default().into());
}

fn refresh_devices(ui: &AppWindow, st: &State) {
    let rows: Vec<DeviceRow> = st
        .watcher
        .current()
        .map(|d| DeviceRow {
            title: d.name.clone().into(),
            subtitle: format!("{} · {} · {}", d.vendor, d.mode, d.usb).into(),
            tab: d.vendor.tab_index().map_or(-1, |i| i as i32),
        })
        .collect();
    ui.set_devices(ModelRc::new(VecModel::from(rows)));
    match &st.device {
        Some(d) => {
            ui.set_device_title(d.name.clone().into());
            ui.set_device_mode(d.mode.display_name().into());
            ui.set_device_ready(d.mode == DeviceMode::SamsungDownload);
        }
        None => {
            ui.set_device_title("Cihaz bekleniyor…".into());
            ui.set_device_mode("".into());
            ui.set_device_ready(false);
        }
    }
}

fn describe_package(path: &std::path::Path) -> String {
    match peek_package(path) {
        Ok(v) if v.is_empty() => "Bu pakette BL/AP/CP/CSC dosyası bulunamadı.".into(),
        Ok(v) => {
            let has = |s: Slot| v.iter().any(|(x, _)| *x == s);
            let mut parts: Vec<String> = v.iter().map(|(s, n)| format!("{}: {n}", s.label())).collect();
            if has(Slot::Csc) && has(Slot::HomeCsc) {
                parts.push("→ Varsayılan: CSC, temiz kurulum (TÜM VERİ SİLİNİR).".into());
            }
            parts.join("\n")
        }
        Err(e) => format!("Okunamadı: {e}"),
    }
}

/// Ask the OS for USB permission (polkit / UAC / macOS admin dialog) on a
/// worker thread, then report back.
fn request_permission(ui: &AppWindow) {
    if ui.get_permission_busy() {
        return;
    }
    ui.set_permission_busy(true);
    push_log(ui, Level::Info, "USB erişim izni isteniyor – şifre penceresini onaylayın…");
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let r = dc_setup::install_usb_access();
        let _ = weak.upgrade_in_event_loop(move |ui| {
            ui.set_permission_busy(false);
            match r {
                Ok(()) => {
                    ui.set_needs_permission(false);
                    push_log(&ui, Level::Success, "USB erişimi ayarlandı (udev kuralı kuruldu).");
                }
                Err(dc_setup::SetupError::Cancelled) => {
                    push_log(&ui, Level::Warn, "İzin verilmedi. Üstteki \"USB izni ver\" ile tekrar deneyebilirsiniz.")
                }
                Err(e) => push_log(&ui, Level::Error, format!("İzin kurulamadı: {e}")),
            }
        });
    });
}

fn pick_file(title: &str, filters: &[(&str, &[&str])]) -> Option<PathBuf> {
    let mut d = rfd::FileDialog::new().set_title(title);
    for (name, ext) in filters {
        d = d.add_filter(*name, ext);
    }
    d.pick_file()
}

// ------------------------------------------------------------------ main

fn main() -> Result<(), slint::PlatformError> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn,droidconfigurator=info,dc_samsung=info,dc_usb=info")).init();
    let ui = AppWindow::new()?;
    ui.set_log(ModelRc::new(VecModel::<LogLine>::default()));
    let state = Rc::new(RefCell::new(State { slot_enabled: [true; 5], ..Default::default() }));
    refresh_slots(&ui, &state.borrow());
    push_log(&ui, Level::Info, "DroidConfigurator hazır. Cihazı Download moduna alıp USB ile bağlayın.");

    // ---------------------------------------------------- hotplug polling
    let timer = slint::Timer::default();
    {
        let ui_w = ui.as_weak();
        let state = state.clone();
        let poll = move || {
            let Some(ui) = ui_w.upgrade() else { return };
            let mut st = state.borrow_mut();
            let changes = st.watcher.poll();
            for d in &changes.removed {
                push_log(&ui, Level::Warn, format!("Bağlantı kesildi: {}", d.summary()));
                if st.device.as_ref().is_some_and(|c| c.key == d.key) {
                    st.device = None;
                }
            }
            for d in &changes.added {
                push_log(&ui, Level::Success, format!("Algılandı: {}", d.summary()));
                // Newest device wins and its tab opens automatically (not mid-flash).
                if !ui.get_busy() {
                    if let Some(tab) = d.vendor.tab_index() {
                        ui.set_active_tab(tab as i32);
                    }
                    st.device = Some(d.clone());
                }
            }
            let mut changed = !changes.added.is_empty() || !changes.removed.is_empty();
            if st.device.is_none() {
                let fallback = st.watcher.current().find(|d| d.vendor != Vendor::Unknown).cloned();
                changed |= fallback.is_some();
                st.device = fallback;
            }
            if changed {
                refresh_devices(&ui, &st);
                let denied = st
                    .watcher
                    .current()
                    .any(|d| dc_setup::check_access(&d.key) == dc_setup::Access::Denied);
                ui.set_needs_permission(denied);
                if denied && !st.permission_prompted {
                    st.permission_prompted = true;
                    request_permission(&ui);
                }
            }
        };
        poll();
        timer.start(slint::TimerMode::Repeated, Duration::from_millis(800), poll);
    }

    {
        let ui_w = ui.as_weak();
        ui.on_grant_permission(move || request_permission(&ui_w.unwrap()));
    }

    // ---------------------------------------------------- file pickers
    {
        let (ui_w, state) = (ui.as_weak(), state.clone());
        ui.on_pick_package(move || {
            let ui = ui_w.unwrap();
            let Some(p) = pick_file("Firmware paketi", &[("Samsung firmware", &["zip", "tar", "md5"])]) else { return };
            ui.set_package_path(p.display().to_string().into());
            ui.set_package_summary(describe_package(&p).into());
            ui.set_result(0);
            state.borrow_mut().package = Some(p);
        });
    }
    {
        let (ui_w, state) = (ui.as_weak(), state.clone());
        ui.on_full_csc_changed(move || {
            let ui = ui_w.unwrap();
            if let Some(p) = &state.borrow().package {
                let mut s = describe_package(p);
                if !ui.get_opt_full_csc() {
                    s = s.replace("Varsayılan: CSC, temiz kurulum (TÜM VERİ SİLİNİR)", "HOME_CSC kullanılacak (veriler korunur)");
                }
                ui.set_package_summary(s.into());
            }
        });
    }
    {
        let (ui_w, state) = (ui.as_weak(), state.clone());
        ui.on_pick_slot(move |i| {
            let i = i as usize;
            let Some(p) = pick_file(SLOTS[i].label(), &[("tar / tar.md5", &["tar", "md5"])]) else { return };
            let mut st = state.borrow_mut();
            st.slot_paths[i] = Some(p);
            st.slot_enabled[i] = true;
            refresh_slots(&ui_w.unwrap(), &st);
        });
    }
    {
        let (ui_w, state) = (ui.as_weak(), state.clone());
        ui.on_clear_slot(move |i| {
            let mut st = state.borrow_mut();
            st.slot_paths[i as usize] = None;
            refresh_slots(&ui_w.unwrap(), &st);
        });
    }
    {
        let (ui_w, state) = (ui.as_weak(), state.clone());
        ui.on_toggle_slot(move |i, v| {
            let mut st = state.borrow_mut();
            st.slot_enabled[i as usize] = v;
            refresh_slots(&ui_w.unwrap(), &st);
        });
    }
    {
        let (ui_w, state) = (ui.as_weak(), state.clone());
        ui.on_pick_pit(move || {
            let Some(p) = pick_file("PIT", &[("PIT", &["pit"])]) else { return };
            let mut st = state.borrow_mut();
            st.pit = Some(p);
            refresh_slots(&ui_w.unwrap(), &st);
        });
    }
    {
        let (ui_w, state) = (ui.as_weak(), state.clone());
        ui.on_clear_pit(move || {
            let mut st = state.borrow_mut();
            st.pit = None;
            refresh_slots(&ui_w.unwrap(), &st);
        });
    }

    // ---------------------------------------------------- jobs
    let start_job = {
        let (ui_w, state) = (ui.as_weak(), state.clone());
        move |flash: bool| {
            let ui = ui_w.unwrap();
            let mut st = state.borrow_mut();
            let advanced = ui.get_advanced();

            // Collect inputs on the UI thread; open/verify on the worker.
            let manual: Vec<PathBuf> = (0..SLOTS.len())
                .filter(|&i| st.slot_enabled[i])
                .filter_map(|i| st.slot_paths[i].clone())
                .collect();
            let package = st.package.clone();
            if advanced && manual.is_empty() || !advanced && package.is_none() {
                push_log(&ui, Level::Warn, "Önce firmware dosyası seçin.");
                return;
            }
            let device = st.device.clone().filter(|d| d.mode == DeviceMode::SamsungDownload);
            if flash && device.is_none() {
                push_log(&ui, Level::Warn, "Download modunda Samsung cihaz yok.");
                return;
            }
            let opts = FlashOptions {
                auto_reboot: ui.get_opt_auto_reboot(),
                reboot_to_download: ui.get_opt_reboot_download(),
                verify_md5: ui.get_opt_verify_md5(),
                re_partition: advanced && ui.get_opt_repartition(),
                nand_erase: advanced && ui.get_opt_nand_erase(),
                part_size: None,
                pit_override: None,
                wipe_partitions: if advanced && ui.get_opt_deep_clean() {
                    dc_samsung::pit::DEEP_CLEAN_PARTITIONS.iter().map(|s| s.to_string()).collect()
                } else {
                    Vec::new()
                },
            };
            let pit_path = st.pit.clone().filter(|_| advanced);
            let full_csc = ui.get_opt_full_csc();
            let cancel = CancelToken::new();
            st.cancel = Some(cancel.clone());

            ui.set_busy(true);
            ui.set_result(1);
            ui.set_progress(0.0);
            ui.set_stage(if flash { "Başlıyor…" } else { "Doğrulanıyor…" }.into());

            let sink = UiSink(ui.as_weak());
            std::thread::spawn(move || {
                let fail = |msg: String| {
                    sink.emit(Event::Log(Level::Error, msg.clone()));
                    sink.emit(Event::Finished { ok: false, message: msg });
                };
                sink.emit(Event::Stage("Dosyalar hazırlanıyor".into()));
                let fw = if advanced {
                    manual.iter().map(TarFile::open).collect::<Result<Vec<_>, _>>().map(FirmwareSet::new)
                } else {
                    FirmwareSet::from_package(package.unwrap(), full_csc)
                };
                let fw = match fw {
                    Ok(f) => f,
                    Err(e) => return fail(format!("Firmware okunamadı: {e}")),
                };
                if !flash {
                    let r = dc_samsung::verify_files(&fw, &sink, &cancel);
                    sink.emit(Event::Finished {
                        ok: r.is_ok(),
                        message: r.err().map(|e| e.to_string()).unwrap_or_else(|| "MD5 OK".into()),
                    });
                    return;
                }
                let mut opts = opts;
                if let Some(p) = pit_path {
                    match std::fs::read(&p) {
                        Ok(b) => opts.pit_override = Some(b),
                        Err(e) => return fail(format!("PIT okunamadı: {e}")),
                    }
                }
                let transport = match dc_usb::open_device(&device.unwrap()) {
                    Ok(t) => t,
                    Err(e) if dc_usb::is_permission_error(&e) => {
                        return fail("USB erişim izni yok – üstteki \"USB izni ver\" düğmesini kullanın.".into())
                    }
                    Err(e) => return fail(e.to_string()),
                };
                let _ = dc_samsung::run_flash(transport, &fw, &opts, &sink, &cancel);
            });
        }
    };
    {
        let f = start_job.clone();
        ui.on_start_flash(move || f(true));
    }
    ui.on_verify_only(move || start_job(false));
    {
        let state = state.clone();
        ui.on_cancel(move || {
            if let Some(c) = &state.borrow().cancel {
                c.cancel();
            }
        });
    }
    {
        let (ui_w, state) = (ui.as_weak(), state.clone());
        ui.on_reset(move || {
            let ui = ui_w.unwrap();
            let mut st = state.borrow_mut();
            st.package = None;
            st.slot_paths = Default::default();
            st.slot_enabled = [true; 5];
            st.pit = None;
            refresh_slots(&ui, &st);
            ui.set_package_path("".into());
            ui.set_package_summary("Firmware .zip dosyası, klasör veya tek .tar.md5 seçin. Dosyalar (BL/AP/CP/CSC) otomatik atanır.".into());
            ui.set_progress(0.0);
            ui.set_result(0);
            ui.set_stage("Hazır".into());
            if let Some(m) = ui.get_log().as_any().downcast_ref::<VecModel<LogLine>>() {
                m.clear();
            }
        });
    }

    ui.run()
}
