//! KADENCE: Precision Soundboard & Audio Studio (100% Pure Rust, Windows Capture APO).
//! Single-file distribution (embeds APO DLL + elevated installer) with Dark Minimal Mitr UI.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod hotkeys;
mod i18n;
mod storage;

use audio::{
    compute_waveform, decode_and_prepare, export_edited_wav, generate_beep, probe_duration,
    AudioPlayer, ClipPlayOpts, PlayerInit, DEFAULT_RATE,
};
use eframe::egui::{
    self, Align, Align2, Area, Color32, Event, FontData, FontDefinitions, FontFamily, FontId, Id,
    Key, Layout, Margin, Order, Pos2, Rect, RichText, Rounding, ScrollArea, Sense, Stroke,
    TextEdit, Vec2,
};
use hotkeys::{egui_key_to_vk, vk_label, GlobalHotkeyListener, Hotkey, HotkeyEvent};
use i18n::{t, COUNTRIES};
use shared_ring::devices::{enumerate_capture_devices, is_com_apo_registered, CaptureDeviceInfo};
use shared_ring::PROGRAM_DATA_DIR;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use storage::{load_config, save_config, AppConfig, ClipEntry, Lang};

// Embedded Mitr Thai + Latin fonts
const MITR_REGULAR: &[u8] = include_bytes!("../assets/fonts/Mitr-Regular.ttf");
const MITR_MEDIUM: &[u8] = include_bytes!("../assets/fonts/Mitr-Medium.ttf");

// Embedded Windows Capture APO DLL for 1-file distribution
#[cfg(windows)]
const EMBEDDED_APO_DLL: &[u8] = include_bytes!("../../../dist/free_soundpad_apo.dll");

const INSTALL_RESULT_FILE: &str = r"C:\ProgramData\FreeSoundpad\install_result.txt";
const APP_BRAND: &str = "KADENCE";

// Refined Dark Minimal palette (obsidian, graphite, ivory, muted steel, champagne gold)
const BG: Color32 = Color32::from_rgb(0x0B, 0x0C, 0x0F);
const SIDEBAR_BG: Color32 = Color32::from_rgb(0x0F, 0x11, 0x16);
const SURFACE: Color32 = Color32::from_rgb(0x14, 0x17, 0x1E);
const ELEVATED: Color32 = Color32::from_rgb(0x1B, 0x1F, 0x28);
const BORDER: Color32 = Color32::from_rgb(0x23, 0x28, 0x34);
const TEXT: Color32 = Color32::from_rgb(0xEC, 0xEE, 0xF2);
const TEXT_SOFT: Color32 = Color32::from_rgb(0xA9, 0xB1, 0xC1);
const MUTED: Color32 = Color32::from_rgb(0x6D, 0x75, 0x86);
const IVORY: Color32 = Color32::from_rgb(0xE6, 0xE8, 0xEE);
const STEEL: Color32 = Color32::from_rgb(0x7D, 0x95, 0xC4);
const GOLD: Color32 = Color32::from_rgb(0xD4, 0xA9, 0x62);
const SAGE: Color32 = Color32::from_rgb(0x58, 0xB8, 0x8A);
const ROSE: Color32 = Color32::from_rgb(0xCF, 0x6A, 0x78);

fn main() -> eframe::Result<()> {
    #[cfg(windows)]
    if let Some(code) = maybe_run_elevated_subcommand() {
        std::process::exit(code);
    }

    #[cfg(windows)]
    let _instance_guard = match acquire_single_instance() {
        Some(g) => g,
        None => {
            focus_existing_window();
            return Ok(());
        }
    };

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([960.0, 660.0])
            .with_min_inner_size([760.0, 540.0])
            .with_title(APP_BRAND)
            .with_drag_and_drop(true),
        ..Default::default()
    };

    eframe::run_native(
        APP_BRAND,
        options,
        Box::new(|cc| Ok(Box::new(KadenceApp::new(cc)))),
    )
}

#[cfg(windows)]
fn maybe_run_elevated_subcommand() -> Option<i32> {
    let args: Vec<String> = std::env::args().collect();
    let mode = args.get(1).map(String::as_str)?;
    if mode != "--install-apo" && mode != "--uninstall-apo" {
        return None;
    }

    let mut device = None;
    let mut i = 2;
    while i < args.len() {
        if args[i] == "--device" && i + 1 < args.len() {
            device = Some(args[i + 1].clone());
            i += 2;
        } else {
            i += 1;
        }
    }

    let res = if mode == "--install-apo" {
        apo_installer::cmd_install_from_bytes(device, EMBEDDED_APO_DLL)
    } else {
        apo_installer::cmd_uninstall(device)
    };

    let _ = std::fs::create_dir_all(PROGRAM_DATA_DIR);
    match res {
        Ok(()) => {
            let msg = if mode == "--install-apo" {
                "OK:ติดตั้งปลั๊กอินเข้าไมค์เรียบร้อยแล้ว!"
            } else {
                "OK:ถอนการติดตั้งปลั๊กอินเรียบร้อยแล้ว"
            };
            let _ = std::fs::write(INSTALL_RESULT_FILE, msg);
            Some(0)
        }
        Err(e) => {
            let _ = std::fs::write(INSTALL_RESULT_FILE, format!("ERR:{e}"));
            Some(2)
        }
    }
}

#[cfg(windows)]
struct SingleInstanceGuard(windows::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

#[cfg(windows)]
fn acquire_single_instance() -> Option<SingleInstanceGuard> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;
    use windows_core::PCWSTR;

    let name: Vec<u16> = OsStr::new("Local\\KadenceSingleInstanceV1")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let Ok(h) = CreateMutexW(None, false, PCWSTR(name.as_ptr())) else {
            return None;
        };
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = windows::Win32::Foundation::CloseHandle(h);
            return None;
        }
        Some(SingleInstanceGuard(h))
    }
}

#[cfg(windows)]
fn focus_existing_window() {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, SetForegroundWindow, ShowWindow, SW_RESTORE,
    };
    use windows_core::PCWSTR;

    let title: Vec<u16> = OsStr::new(APP_BRAND)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        if let Ok(hwnd) = FindWindowW(None, PCWSTR(title.as_ptr())) {
            if !hwnd.0.is_null() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
                let _ = SetForegroundWindow(hwnd);
            }
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
enum SidebarFilter {
    All,
    Favorites,
    Category(String),
}

#[derive(Clone, PartialEq, Eq)]
enum RecordingTarget {
    Clip(String),
    Stop,
    Random,
    Ptt,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DragHandle {
    Start,
    End,
}

struct StudioCache {
    clip_id: String,
    bars: Vec<f32>,
    duration_sec: f32,
}

struct KadenceApp {
    cfg: AppConfig,
    player: AudioPlayer,
    hotkeys: GlobalHotkeyListener,
    filter: SidebarFilter,
    search: String,
    new_category_name: String,
    status: String,
    status_is_error: bool,
    devices: Vec<CaptureDeviceInfo>,
    com_registered: bool,
    last_heartbeat: u64,
    last_heartbeat_advance: Option<Instant>,
    last_device_refresh: Instant,
    awaiting_install_result: Option<Instant>,
    post_install_refresh_until: Option<Instant>,
    welcome_install_feedback: Option<(String, bool)>,
    recording_target: Option<RecordingTarget>,
    // Welcome experience
    show_welcome: bool,
    welcome_step: u8,
    started_at: Instant,
    // Built-in Audio Studio
    studio_clip_id: Option<String>,
    studio_cache: Option<StudioCache>,
    studio_drag: Option<DragHandle>,
    // Luxury custom modals
    show_settings_modal: bool,
    show_discord_modal: bool,
    next_id: u64,
    rng_state: u64,
}

impl KadenceApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        install_mitr_fonts(&cc.egui_ctx);
        apply_dark_minimal_theme(&cc.egui_ctx);

        let mut cfg = load_config();
        let devices = enumerate_capture_devices();
        let com_registered = is_com_apo_registered();
        if cfg.selected_mic_guid.is_none() {
            cfg.selected_mic_guid = devices.first().map(|d| d.guid.clone());
        }

        let player = AudioPlayer::start(PlayerInit {
            mic_gain: cfg.gain,
            monitor_gain: cfg.monitor_gain,
            inject_mic: cfg.inject_mic,
            monitor_local: cfg.monitor_local,
            mute_mic: cfg.mute_mic_while_playing,
            overlap_mode: cfg.overlap_mode,
            loop_mode: cfg.loop_mode,
            ptt_vk: cfg.ptt_vk,
        });
        let hotkeys = GlobalHotkeyListener::start();
        let next_id = cfg
            .clips
            .iter()
            .filter_map(|c| c.id.parse::<u64>().ok())
            .max()
            .unwrap_or(0)
            + 1;
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9E37_79B9_7F4A_7C15);

        let show_welcome = !cfg.welcome_completed;
        let ready_text = t(cfg.language, "พร้อมใช้งาน", "Ready").to_string();

        Self {
            cfg,
            player,
            hotkeys,
            filter: SidebarFilter::All,
            search: String::new(),
            new_category_name: String::new(),
            status: ready_text,
            status_is_error: false,
            devices,
            com_registered,
            last_heartbeat: 0,
            last_heartbeat_advance: None,
            last_device_refresh: Instant::now(),
            awaiting_install_result: None,
            post_install_refresh_until: None,
            welcome_install_feedback: None,
            recording_target: None,
            show_welcome,
            welcome_step: 0,
            started_at: Instant::now(),
            studio_clip_id: None,
            studio_cache: None,
            studio_drag: None,
            show_settings_modal: false,
            show_discord_modal: false,
            next_id,
            rng_state: seed | 1,
        }
    }

    fn lang(&self) -> Lang {
        self.cfg.language
    }

    fn selected_device(&self) -> Option<&CaptureDeviceInfo> {
        let target = self.cfg.selected_mic_guid.as_deref()?;
        self.devices
            .iter()
            .find(|d| d.guid.eq_ignore_ascii_case(target))
            .or_else(|| self.devices.first())
    }

    fn apo_live(&self) -> bool {
        self.last_heartbeat_advance
            .map(|t| t.elapsed() < Duration::from_secs(3))
            .unwrap_or(false)
    }

    fn set_status(&mut self, msg: impl Into<String>, is_err: bool) {
        self.status = msg.into();
        self.status_is_error = is_err;
    }

    fn open_studio(&mut self, clip_id: String) {
        if let Some(clip) = self.cfg.clips.iter().find(|c| c.id == clip_id).cloned() {
            let need_load = self
                .studio_cache
                .as_ref()
                .map(|c| c.clip_id != clip_id)
                .unwrap_or(true);
            if need_load {
                match compute_waveform(Path::new(&clip.path), 160) {
                    Ok((bars, dur)) => {
                        self.studio_cache = Some(StudioCache {
                            clip_id: clip_id.clone(),
                            bars,
                            duration_sec: dur.max(clip.duration_sec),
                        });
                    }
                    Err(e) => {
                        self.set_status(format!("โหลดคลื่นเสียงไม่สำเร็จ: {e}"), true);
                        self.studio_cache = Some(StudioCache {
                            clip_id: clip_id.clone(),
                            bars: vec![0.15; 160],
                            duration_sec: clip.duration_sec.max(1.0),
                        });
                    }
                }
            }
            self.studio_clip_id = Some(clip_id);
            self.studio_drag = None;
        }
    }

    fn start_recording(&mut self, ctx: &egui::Context, target: RecordingTarget) {
        while self.hotkeys.rx.try_recv().is_ok() {}
        ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
        self.recording_target = Some(target);
        self.set_status(
            t(
                self.lang(),
                "กดปุ่มที่ต้องการบนคีย์บอร์ด (กด Esc เพื่อยกเลิก)",
                "Press any key to bind (Esc to cancel)",
            ),
            false,
        );
    }

    fn apply_recorded_hotkey(&mut self, target: RecordingTarget, hk: Hotkey) {
        if hk.vk == 0x1B && !hk.ctrl && !hk.alt && !hk.shift {
            self.set_status(t(self.lang(), "ยกเลิกการตั้งปุ่มแล้ว", "Binding cancelled"), false);
            return;
        }

        match target {
            RecordingTarget::Clip(id) => {
                for other in &mut self.cfg.clips {
                    if other.id != id && other.hotkey == Some(hk) {
                        other.hotkey = None;
                    }
                }
                let bound_name = self
                    .cfg
                    .clips
                    .iter_mut()
                    .find(|c| c.id == id)
                    .map(|clip| {
                        clip.hotkey = Some(hk);
                        clip.name.clone()
                    });
                if let Some(name) = bound_name {
                    self.set_status(format!("{} → {}", hk.display(), name), false);
                }
            }
            RecordingTarget::Stop => {
                self.cfg.stop_hotkey = Some(hk);
                self.set_status(format!("Stop: {}", hk.display()), false);
            }
            RecordingTarget::Random => {
                self.cfg.random_hotkey = Some(hk);
                self.set_status(format!("Random: {}", hk.display()), false);
            }
            RecordingTarget::Ptt => {
                self.cfg.ptt_vk = Some(hk.vk);
                self.player.set_ptt_vk(Some(hk.vk));
                self.set_status(format!("Auto PTT: {}", vk_label(hk.vk)), false);
            }
        }
        save_config(&self.cfg);
    }

    fn handle_hotkeys(&mut self, ctx: &egui::Context) {
        if let Some(target) = self.recording_target.clone() {
            let mut captured: Option<Hotkey> = None;

            if let Ok(HotkeyEvent::Pressed(hk)) = self.hotkeys.rx.try_recv() {
                captured = Some(hk);
            }

            if captured.is_none() {
                captured = ctx.input(|i| {
                    for ev in &i.events {
                        if let Event::Key {
                            key,
                            pressed: true,
                            repeat: false,
                            modifiers,
                            ..
                        } = ev
                        {
                            if *key == Key::Escape
                                && !modifiers.ctrl
                                && !modifiers.alt
                                && !modifiers.shift
                            {
                                return Some(Hotkey {
                                    vk: 0x1B,
                                    ctrl: false,
                                    alt: false,
                                    shift: false,
                                });
                            }
                            if let Some(vk) = egui_key_to_vk(*key) {
                                return Some(Hotkey {
                                    vk,
                                    ctrl: modifiers.ctrl,
                                    alt: modifiers.alt,
                                    shift: modifiers.shift,
                                });
                            }
                        }
                    }
                    None
                });
            }

            if let Some(hk) = captured {
                self.recording_target = None;
                while self.hotkeys.rx.try_recv().is_ok() {}
                self.apply_recorded_hotkey(target, hk);
            }
            return;
        }

        let typing_in_app = ctx.wants_keyboard_input();
        while let Ok(HotkeyEvent::Pressed(hk)) = self.hotkeys.rx.try_recv() {
            if typing_in_app || self.show_welcome {
                continue;
            }
            if self.cfg.stop_hotkey == Some(hk) {
                self.player.stop();
                self.set_status(t(self.lang(), "หยุดเสียงแล้ว", "Stopped"), false);
                continue;
            }
            if self.cfg.random_hotkey == Some(hk) {
                self.play_random_visible();
                continue;
            }
            if let Some(id) = self
                .cfg
                .clips
                .iter()
                .find(|c| c.hotkey == Some(hk))
                .map(|c| c.id.clone())
            {
                self.play_clip(&id);
            }
        }
    }

    fn refresh_devices(&mut self) {
        self.devices = enumerate_capture_devices();
        self.com_registered = is_com_apo_registered();
        let current_valid = self.cfg.selected_mic_guid.as_deref().is_some_and(|g| {
            self.devices
                .iter()
                .any(|d| d.guid.eq_ignore_ascii_case(g))
        });
        if !current_valid {
            if let Some(first) = self.devices.first() {
                self.cfg.selected_mic_guid = Some(first.guid.clone());
            }
        }
        self.player.reload_ring();
        self.last_device_refresh = Instant::now();
    }

    fn add_paths(&mut self, paths: Vec<PathBuf>) {
        let target_cat = match &self.filter {
            SidebarFilter::Category(c) => c.clone(),
            _ => self
                .cfg
                .categories
                .first()
                .cloned()
                .unwrap_or_else(|| "ทั่วไป".to_string()),
        };

        let mut added = 0usize;
        for path in paths {
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            if !matches!(ext.as_str(), "mp3" | "wav" | "ogg" | "flac" | "m4a" | "aac") {
                continue;
            }
            let path_str = path.to_string_lossy().to_string();
            if self
                .cfg
                .clips
                .iter()
                .any(|c| c.path.eq_ignore_ascii_case(&path_str))
            {
                continue;
            }
            let name = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("clip")
                .to_string();
            let duration_sec = probe_duration(&path).unwrap_or(0.0);
            let id = self.next_id.to_string();
            self.next_id += 1;
            self.cfg.clips.push(ClipEntry {
                id,
                name,
                path: path_str,
                hotkey: None,
                duration_sec,
                category: target_cat.clone(),
                favorite: matches!(self.filter, SidebarFilter::Favorites),
                volume: 1.0,
                trim_start_sec: 0.0,
                trim_end_sec: 0.0,
                speed: 1.0,
                fade_in_sec: 0.0,
                fade_out_sec: 0.0,
            });
            added += 1;
        }
        if added > 0 {
            save_config(&self.cfg);
            let msg = match self.lang() {
                Lang::Th => format!("เพิ่มไฟล์เสียง {added} รายการแล้ว"),
                Lang::En => format!("Added {added} sound(s)"),
            };
            self.set_status(msg, false);
        }
    }

    fn clip_opts(entry: &ClipEntry) -> ClipPlayOpts {
        ClipPlayOpts {
            volume: entry.volume,
            trim_start_sec: entry.trim_start_sec,
            trim_end_sec: entry.trim_end_sec,
            speed: entry.speed,
            fade_in_sec: entry.fade_in_sec,
            fade_out_sec: entry.fade_out_sec,
        }
    }

    fn play_clip(&mut self, clip_id: &str) {
        let Some(entry) = self.cfg.clips.iter().find(|c| c.id == clip_id).cloned() else {
            return;
        };
        let target_rate = self.player.state.apo_mic_rate.load(Ordering::Acquire);
        let rate = if target_rate >= 8_000 {
            target_rate
        } else {
            DEFAULT_RATE
        };
        let opts = Self::clip_opts(&entry);
        match decode_and_prepare(Path::new(&entry.path), rate, self.cfg.normalize, opts) {
            Ok(mut decoded) => {
                decoded.id = entry.id.clone();
                decoded.name = entry.name.clone();
                self.player.play(decoded);
                self.set_status(entry.name, false);
            }
            Err(e) => {
                self.set_status(format!("Error: {e}"), true);
            }
        }
    }

    fn filtered_clip_ids(&self) -> Vec<String> {
        let q = self.search.trim().to_ascii_lowercase();
        self.cfg
            .clips
            .iter()
            .filter(|c| match &self.filter {
                SidebarFilter::All => true,
                SidebarFilter::Favorites => c.favorite,
                SidebarFilter::Category(cat) => c.category == *cat,
            })
            .filter(|c| q.is_empty() || c.name.to_ascii_lowercase().contains(&q))
            .map(|c| c.id.clone())
            .collect()
    }

    fn current_view_title(&self) -> String {
        match &self.filter {
            SidebarFilter::All => t(self.lang(), "เสียงทั้งหมด", "All Sounds").to_string(),
            SidebarFilter::Favorites => t(self.lang(), "รายการโปรด", "Favorites").to_string(),
            SidebarFilter::Category(cat) => cat.clone(),
        }
    }

    fn play_random_visible(&mut self) {
        let ids = self.filtered_clip_ids();
        if ids.is_empty() {
            self.set_status(
                t(self.lang(), "ยังไม่มีเสียงให้สุ่ม", "No sounds to shuffle"),
                true,
            );
            return;
        }
        let mut x = self.rng_state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng_state = x;
        let idx = (x.wrapping_mul(0x2545_F491_4F6C_DD1D) as usize) % ids.len();
        let chosen = ids[idx].clone();
        self.play_clip(&chosen);
    }

    fn launch_embedded_installer(&mut self, install: bool) {
        let Some(dev_guid) = self.selected_device().map(|d| d.guid.clone()) else {
            let msg = t(self.lang(), "กรุณาเลือกไมโครโฟนก่อน", "Select a microphone first");
            self.set_status(msg, true);
            self.welcome_install_feedback = Some((msg.to_string(), true));
            return;
        };
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let workdir = exe.parent().unwrap_or(Path::new(".")).to_path_buf();
        let _ = std::fs::remove_file(INSTALL_RESULT_FILE);
        self.welcome_install_feedback = None;
        let flag = if install {
            "--install-apo"
        } else {
            "--uninstall-apo"
        };
        let params = format!("{flag} --device \"{dev_guid}\"");
        match shell_execute_runas_hidden(&exe, &params, &workdir) {
            Ok(()) => {
                self.awaiting_install_result = Some(Instant::now());
                self.set_status(
                    if install {
                        t(
                            self.lang(),
                            "กำลังติดตั้งปลั๊กอินเข้าไมค์...",
                            "Installing microphone engine...",
                        )
                    } else {
                        t(
                            self.lang(),
                            "กำลังถอนการติดตั้งปลั๊กอิน...",
                            "Uninstalling microphone engine...",
                        )
                    },
                    false,
                );
            }
            Err(e) => {
                let msg = format!("Admin error: {e}");
                self.set_status(&msg, true);
                self.welcome_install_feedback = Some((msg, true));
            }
        }
    }

    fn poll_install_result(&mut self) {
        let Some(started) = self.awaiting_install_result else {
            return;
        };
        if let Ok(raw) = std::fs::read_to_string(INSTALL_RESULT_FILE) {
            let _ = std::fs::remove_file(INSTALL_RESULT_FILE);
            self.awaiting_install_result = None;
            self.post_install_refresh_until = Some(Instant::now() + Duration::from_secs(6));
            self.refresh_devices();
            if let Some(ok_msg) = raw.strip_prefix("OK:") {
                let localized = if ok_msg.contains("ถอน") {
                    t(
                        self.lang(),
                        "ถอนการติดตั้งปลั๊กอินเรียบร้อยแล้ว",
                        "Audio engine uninstalled successfully.",
                    )
                    .to_string()
                } else {
                    t(
                        self.lang(),
                        "ติดตั้งปลั๊กอินผ่านแล้ว! พร้อมเข้าสู่ KADENCE ได้เลย",
                        "Installation succeeded! Ready to launch KADENCE.",
                    )
                    .to_string()
                };
                self.set_status(&localized, false);
                self.welcome_install_feedback = Some((localized, false));
            } else if let Some(err_msg) = raw.strip_prefix("ERR:") {
                let err = err_msg.trim().to_string();
                self.set_status(&err, true);
                self.welcome_install_feedback = Some((err, true));
            } else {
                let msg = raw.trim().to_string();
                self.set_status(&msg, false);
                self.welcome_install_feedback = Some((msg, false));
            }
        } else if started.elapsed() > Duration::from_secs(25) {
            self.awaiting_install_result = None;
            self.post_install_refresh_until = Some(Instant::now() + Duration::from_secs(4));
            self.refresh_devices();
            let msg = t(
                self.lang(),
                "ไม่ได้รับผลจากหน้าต่าง Admin (อาจถูกยกเลิก) ลองกดติดตั้งอีกครั้ง",
                "No response from Admin prompt (it may have been cancelled). Please try again.",
            )
            .to_string();
            self.set_status(&msg, true);
            self.welcome_install_feedback = Some((msg, true));
        }
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        if !dropped.is_empty() {
            self.add_paths(dropped);
        }
    }

    fn poll_apo_heartbeat(&mut self) {
        let hb = self.player.state.apo_heartbeat.load(Ordering::Acquire);
        if hb != self.last_heartbeat {
            self.last_heartbeat = hb;
            if hb > 0 {
                self.last_heartbeat_advance = Some(Instant::now());
            }
        }
        let fast_poll = self.devices.is_empty()
            || self
                .post_install_refresh_until
                .is_some_and(|until| Instant::now() < until);
        if fast_poll && self.last_device_refresh.elapsed() >= Duration::from_millis(650) {
            self.refresh_devices();
            if self
                .selected_device()
                .map(|d| d.apo_installed)
                .unwrap_or(false)
            {
                self.post_install_refresh_until = None;
            }
        } else if self.last_device_refresh.elapsed() >= Duration::from_secs(6) {
            self.com_registered = is_com_apo_registered();
            if self.show_welcome && self.welcome_step == 2 {
                self.refresh_devices();
            } else {
                self.last_device_refresh = Instant::now();
            }
        }
    }
}

impl eframe::App for KadenceApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_hotkeys(ctx);
        self.handle_dropped_files(ctx);
        self.poll_apo_heartbeat();
        self.poll_install_result();

        let selected_installed = self
            .selected_device()
            .map(|d| d.apo_installed)
            .unwrap_or(false);

        if self.show_welcome {
            ctx.request_repaint(); // Smooth 60fps generative waveform welcome animation
            self.render_welcome(ctx, selected_installed);
            return;
        }

        ctx.request_repaint_after(Duration::from_millis(40));

        let active_id = self
            .player
            .active_clip_id
            .lock()
            .ok()
            .and_then(|g| g.clone());
        let active_name = self
            .player
            .active_clip_name
            .lock()
            .ok()
            .and_then(|g| g.clone());
        let is_playing = self.player.state.is_playing.load(Ordering::Acquire);
        let is_paused = self.player.state.is_paused.load(Ordering::Acquire);
        let progress_ms = self.player.state.progress_ms.load(Ordering::Relaxed);
        let duration_ms = self.player.state.duration_ms.load(Ordering::Relaxed);
        let peak_level = self.player.state.peak_level();
        let apo_live = self.apo_live();

        self.render_bottom_bar(
            ctx,
            active_name.as_deref(),
            is_playing,
            is_paused,
            progress_ms,
            duration_ms,
            peak_level,
        );
        self.render_sidebar(ctx, selected_installed, apo_live);

        if self.studio_clip_id.is_some() {
            self.render_audio_studio(ctx, active_id.as_deref(), is_playing, progress_ms, duration_ms);
        } else {
            self.render_main_stage(ctx, active_id.as_deref(), is_playing, selected_installed);
        }

        self.render_settings_modal(ctx, selected_installed);
        self.render_discord_modal(ctx);
    }
}

impl KadenceApp {
    /// Official animated KADENCE Welcome screen (Intro -> Language & Region -> Mic Engine).
    fn render_welcome(&mut self, ctx: &egui::Context, selected_installed: bool) {
        let elapsed = self.started_at.elapsed().as_secs_f32();
        let lang = self.lang();

        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(BG))
            .show(ctx, |ui| {
                let rect = ui.max_rect();
                let painter = ui.painter();

                // 1) Subtle ambient obsidian radial glow
                let pulse = 0.5 + 0.5 * (elapsed * 1.1).sin();
                let center = rect.center();
                for (r, alpha) in [(320.0, 7u8), (220.0, 11u8), (130.0, 14u8)] {
                    let radius = r + pulse * 14.0;
                    painter.circle_filled(
                        center,
                        radius,
                        Color32::from_rgba_unmultiplied(0x7D, 0x95, 0xC4, alpha),
                    );
                }

                // 2) Flowing generative harmonic sine-wave ribbons across full viewport
                let ribbon_specs: [(f32, f32, f32, Color32); 3] = [
                    (
                        0.0085,
                        1.25,
                        32.0,
                        Color32::from_rgba_unmultiplied(0x7D, 0x95, 0xC4, 52),
                    ),
                    (
                        0.012,
                        -0.95,
                        22.0,
                        Color32::from_rgba_unmultiplied(0xD4, 0xA9, 0x62, 42),
                    ),
                    (
                        0.006,
                        0.7,
                        42.0,
                        Color32::from_rgba_unmultiplied(0xE6, 0xE8, 0xEE, 24),
                    ),
                ];
                let steps = 96usize;
                for (freq, speed, amp, col) in ribbon_specs {
                    let mut pts = Vec::with_capacity(steps + 1);
                    for s in 0..=steps {
                        let frac = s as f32 / steps as f32;
                        let x = rect.min.x + frac * rect.width();
                        // Envelope tapers smoothly at viewport edges
                        let env = (frac * std::f32::consts::PI).sin().powf(1.3);
                        let y = center.y
                            + ((x * freq + elapsed * speed).sin() * amp
                                + (x * freq * 1.7 - elapsed * speed * 0.6).cos() * (amp * 0.35))
                                * env;
                        pts.push(Pos2::new(x, y));
                    }
                    painter.add(egui::Shape::line(pts, Stroke::new(1.5, col)));
                }

                // 3) Centered official onboarding card
                let card_w = 520.0;
                let card_h = match self.welcome_step {
                    0 => 320.0,
                    1 => 430.0,
                    _ => 395.0,
                };
                let card_rect = Rect::from_center_size(center, Vec2::new(card_w, card_h));

                ui.allocate_ui_at_rect(card_rect, |ui| {
                    egui::Frame::none()
                        .fill(Color32::from_rgba_unmultiplied(0x13, 0x16, 0x1D, 238))
                        .stroke(Stroke::new(1.0, BORDER))
                        .rounding(Rounding::same(18.0))
                        .inner_margin(Margin::symmetric(34.0, 28.0))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.set_min_height(card_h - 56.0);

                            // Step progress dots at top
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new("KADENCE  ·  OFFICIAL")
                                        .size(10.5)
                                        .color(MUTED),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    for step in (0..3u8).rev() {
                                        let active = self.welcome_step == step;
                                        let w = if active { 18.0 } else { 6.0 };
                                        let (r, _) =
                                            ui.allocate_exact_size(Vec2::new(w, 6.0), Sense::hover());
                                        ui.painter().rect_filled(
                                            r,
                                            3.0,
                                            if active { IVORY } else { BORDER },
                                        );
                                        ui.add_space(4.0);
                                    }
                                });
                            });

                            ui.add_space(20.0);

                            match self.welcome_step {
                                0 => {
                                    ui.vertical_centered(|ui| {
                                        // Animated 5-bar KADENCE audio emblem
                                        let (emblem_rect, _) = ui.allocate_exact_size(
                                            Vec2::new(56.0, 38.0),
                                            Sense::hover(),
                                        );
                                        let bar_w = 5.0;
                                        let gap = 7.0;
                                        let start_x = emblem_rect.center().x
                                            - (5.0 * bar_w + 4.0 * gap) * 0.5;
                                        for i in 0..5 {
                                            let phase = elapsed * 2.8 + i as f32 * 0.65;
                                            let h = 10.0 + (0.5 + 0.5 * phase.sin()) * 24.0;
                                            let bx = start_x + i as f32 * (bar_w + gap);
                                            let bar = Rect::from_center_size(
                                                Pos2::new(bx + bar_w * 0.5, emblem_rect.center().y),
                                                Vec2::new(bar_w, h),
                                            );
                                            let col = if i == 2 { GOLD } else { IVORY };
                                            ui.painter().rect_filled(bar, 3.0, col);
                                        }

                                        ui.add_space(16.0);
                                        ui.label(
                                            RichText::new(APP_BRAND)
                                                .font(FontId::new(
                                                    32.0,
                                                    FontFamily::Name("MitrMedium".into()),
                                                ))
                                                .color(TEXT),
                                        );
                                        ui.add_space(4.0);
                                        ui.label(
                                            RichText::new(t(
                                                lang,
                                                "ซาวด์บอร์ดและสตูดิโอแต่งเสียงระดับโปร ฟรี 100%",
                                                "Precision Soundboard & Audio Studio · Free Forever",
                                            ))
                                            .size(13.0)
                                            .color(TEXT_SOFT),
                                        );
                                        ui.add_space(6.0);
                                        ui.label(
                                            RichText::new(t(
                                                lang,
                                                "แทรกเสียงเข้าไมค์ตรงผ่าน Windows APO · ไม่ต้องลง Virtual Cable",
                                                "Direct Windows APO mic injection · Zero virtual cables",
                                            ))
                                            .size(11.5)
                                            .color(MUTED),
                                        );

                                        ui.add_space(28.0);
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new(t(
                                                        lang,
                                                        "เริ่มต้นใช้งาน  →",
                                                        "Get Started  →",
                                                    ))
                                                    .font(FontId::new(
                                                        13.5,
                                                        FontFamily::Name("MitrMedium".into()),
                                                    ))
                                                    .color(BG),
                                                )
                                                .fill(IVORY)
                                                .rounding(Rounding::same(10.0))
                                                .min_size(Vec2::new(190.0, 40.0)),
                                            )
                                            .clicked()
                                        {
                                            self.welcome_step = 1;
                                        }
                                    });
                                }
                                1 => {
                                    ui.label(
                                        RichText::new(t(
                                            lang,
                                            "เลือกภาษาและภูมิภาค",
                                            "Language & Region",
                                        ))
                                        .font(FontId::new(
                                            19.0,
                                            FontFamily::Name("MitrMedium".into()),
                                        ))
                                        .color(TEXT),
                                    );
                                    ui.label(
                                        RichText::new(t(
                                            lang,
                                            "ปรับแต่ง KADENCE ให้เหมาะกับภาษาและประเทศของคุณ",
                                            "Personalize KADENCE for your language and region",
                                        ))
                                        .size(12.0)
                                        .color(MUTED),
                                    );

                                    ui.add_space(16.0);
                                    ui.label(
                                        RichText::new(t(lang, "ภาษา (Language)", "Language"))
                                            .size(11.5)
                                            .color(TEXT_SOFT),
                                    );
                                    ui.add_space(6.0);
                                    ui.horizontal(|ui| {
                                        let half = (ui.available_width() - 10.0) * 0.5;
                                        for (opt, lbl) in
                                            [(Lang::Th, "ภาษาไทย"), (Lang::En, "English")]
                                        {
                                            let active = self.cfg.language == opt;
                                            let btn = egui::Button::new(
                                                RichText::new(lbl)
                                                    .size(13.0)
                                                    .color(if active { BG } else { TEXT_SOFT }),
                                            )
                                            .fill(if active { IVORY } else { ELEVATED })
                                            .stroke(Stroke::new(
                                                1.0,
                                                if active { IVORY } else { BORDER },
                                            ))
                                            .rounding(Rounding::same(9.0))
                                            .min_size(Vec2::new(half, 36.0));
                                            if ui.add(btn).clicked() {
                                                self.cfg.language = opt;
                                                save_config(&self.cfg);
                                            }
                                        }
                                    });

                                    ui.add_space(16.0);
                                    ui.label(
                                        RichText::new(t(lang, "ประเทศ / ภูมิภาค", "Country / Region"))
                                            .size(11.5)
                                            .color(TEXT_SOFT),
                                    );
                                    ui.add_space(6.0);

                                    let half = (ui.available_width() - 8.0) * 0.5;
                                    for pair in COUNTRIES.chunks(2) {
                                        ui.horizontal(|ui| {
                                            for &(code, label) in pair {
                                                let active = self.cfg.country == code;
                                                let btn = egui::Button::new(
                                                    RichText::new(label)
                                                        .size(12.0)
                                                        .color(if active { TEXT } else { MUTED }),
                                                )
                                                .fill(if active { ELEVATED } else { BG })
                                                .stroke(Stroke::new(
                                                    1.0,
                                                    if active { STEEL } else { BORDER },
                                                ))
                                                .rounding(Rounding::same(8.0))
                                                .min_size(Vec2::new(half, 32.0));
                                                if ui.add(btn).clicked() {
                                                    self.cfg.country = code.to_string();
                                                    save_config(&self.cfg);
                                                }
                                            }
                                        });
                                        ui.add_space(6.0);
                                    }

                                    ui.add_space(14.0);
                                    ui.horizontal(|ui| {
                                        if quiet_button(
                                            ui,
                                            t(lang, "← ย้อนกลับ", "← Back"),
                                            Vec2::new(92.0, 34.0),
                                        )
                                        .clicked()
                                        {
                                            self.welcome_step = 0;
                                        }
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            if ui
                                                .add(
                                                    egui::Button::new(
                                                        RichText::new(t(
                                                            lang,
                                                            "ถัดไป  →",
                                                            "Continue  →",
                                                        ))
                                                        .size(13.0)
                                                        .color(BG),
                                                    )
                                                    .fill(IVORY)
                                                    .rounding(Rounding::same(9.0))
                                                    .min_size(Vec2::new(124.0, 34.0)),
                                                )
                                                .clicked()
                                            {
                                                self.welcome_step = 2;
                                            }
                                        });
                                    });
                                }
                                _ => {
                                    ui.label(
                                        RichText::new(t(
                                            lang,
                                            "พร้อมเชื่อมต่อกับไมโครโฟนของคุณ",
                                            "Audio Engine Setup",
                                        ))
                                        .font(FontId::new(
                                            19.0,
                                            FontFamily::Name("MitrMedium".into()),
                                        ))
                                        .color(TEXT),
                                    );
                                    ui.add_space(4.0);
                                    ui.label(
                                        RichText::new(t(
                                            lang,
                                            "เลือกไมค์หลักที่ต้องการส่งเสียงเข้า Discord และเกม",
                                            "Select your primary microphone for Discord & games",
                                        ))
                                        .size(12.0)
                                        .color(MUTED),
                                    );

                                    ui.add_space(16.0);
                                    let busy = self.awaiting_install_result.is_some();
                                    let has_mic = self.selected_device().is_some();
                                    let card_border = if selected_installed && !busy {
                                        SAGE
                                    } else if busy {
                                        STEEL
                                    } else {
                                        BORDER
                                    };

                                    egui::Frame::none()
                                        .fill(BG)
                                        .stroke(Stroke::new(1.0, card_border))
                                        .rounding(Rounding::same(10.0))
                                        .inner_margin(Margin::symmetric(14.0, 12.0))
                                        .show(ui, |ui| {
                                            ui.set_width(ui.available_width());
                                            let mic_name = self
                                                .selected_device()
                                                .map(|d| d.name.clone())
                                                .unwrap_or_else(|| {
                                                    t(
                                                        lang,
                                                        "กำลังค้นหาไมโครโฟน...",
                                                        "Detecting microphone...",
                                                    )
                                                    .to_string()
                                                });

                                            // Allow choosing microphone when multiple capture devices exist
                                            if self.devices.len() > 1 {
                                                let mut chosen = self
                                                    .cfg
                                                    .selected_mic_guid
                                                    .clone()
                                                    .unwrap_or_default();
                                                egui::ComboBox::from_id_salt("welcome_mic_pick")
                                                    .width(ui.available_width())
                                                    .selected_text(&mic_name)
                                                    .show_ui(ui, |ui| {
                                                        for d in &self.devices {
                                                            let suffix = if d.apo_installed {
                                                                "  ✓"
                                                            } else {
                                                                ""
                                                            };
                                                            ui.selectable_value(
                                                                &mut chosen,
                                                                d.guid.clone(),
                                                                format!("{}{}", d.name, suffix),
                                                            );
                                                        }
                                                    });
                                                if Some(&chosen)
                                                    != self.cfg.selected_mic_guid.as_ref()
                                                {
                                                    self.cfg.selected_mic_guid = Some(chosen);
                                                    save_config(&self.cfg);
                                                }
                                                ui.add_space(8.0);
                                            }

                                            ui.horizontal(|ui| {
                                                ui.vertical(|ui| {
                                                    if self.devices.len() <= 1 {
                                                        ui.label(
                                                            RichText::new(&mic_name)
                                                                .size(13.0)
                                                                .color(TEXT),
                                                        );
                                                    }
                                                    if busy {
                                                        ui.horizontal(|ui| {
                                                            ui.spinner();
                                                            ui.label(
                                                                RichText::new(t(
                                                                    lang,
                                                                    "กำลังติดตั้งปลั๊กอินและรีสตาร์ตระบบเสียง...",
                                                                    "Installing engine & restarting Windows Audio...",
                                                                ))
                                                                .size(11.5)
                                                                .color(STEEL),
                                                            );
                                                        });
                                                    } else if selected_installed {
                                                        ui.label(
                                                            RichText::new(t(
                                                                lang,
                                                                "✓ ติดตั้งผ่านแล้ว! พร้อมใช้งานบนไมค์นี้",
                                                                "✓ Installed & Verified · Ready to go",
                                                            ))
                                                            .size(11.5)
                                                            .color(SAGE),
                                                        );
                                                    } else if !has_mic {
                                                        ui.label(
                                                            RichText::new(t(
                                                                lang,
                                                                "ยังไม่พบไมค์ที่เปิดใช้งาน (กดรีเฟรชหลังเสียบไมค์)",
                                                                "No active microphone detected yet",
                                                            ))
                                                            .size(11.5)
                                                            .color(MUTED),
                                                        );
                                                    } else {
                                                        ui.label(
                                                            RichText::new(t(
                                                                lang,
                                                                "ยังไม่ได้ติดตั้งปลั๊กอินบนไมค์นี้",
                                                                "Engine not installed on this mic yet",
                                                            ))
                                                            .size(11.5)
                                                            .color(GOLD),
                                                        );
                                                    }
                                                });
                                                ui.with_layout(
                                                    Layout::right_to_left(Align::Center),
                                                    |ui| {
                                                        if !has_mic && !busy {
                                                            if quiet_button(
                                                                ui,
                                                                t(lang, "รีเฟรช", "Refresh"),
                                                                Vec2::new(84.0, 30.0),
                                                            )
                                                            .clicked()
                                                            {
                                                                self.refresh_devices();
                                                            }
                                                        } else if !selected_installed {
                                                            let btn_text = if busy {
                                                                t(
                                                                    lang,
                                                                    "กำลังติดตั้ง...",
                                                                    "Installing...",
                                                                )
                                                            } else {
                                                                t(
                                                                    lang,
                                                                    "ติดตั้ง 1 คลิก",
                                                                    "1-Click Install",
                                                                )
                                                            };
                                                            if ui
                                                                .add_enabled(
                                                                    !busy && has_mic,
                                                                    egui::Button::new(
                                                                        RichText::new(btn_text)
                                                                            .size(12.0)
                                                                            .color(BG),
                                                                    )
                                                                    .fill(IVORY)
                                                                    .rounding(Rounding::same(8.0))
                                                                    .min_size(Vec2::new(112.0, 32.0)),
                                                                )
                                                                .clicked()
                                                            {
                                                                self.launch_embedded_installer(
                                                                    true,
                                                                );
                                                            }
                                                        }
                                                    },
                                                );
                                            });
                                        });

                                    // Clear pass/fail feedback banner right below mic card
                                    ui.add_space(12.0);
                                    if let Some((msg, is_err)) =
                                        self.welcome_install_feedback.clone()
                                    {
                                        let (bg_c, stroke_c, text_c) = if is_err {
                                            (
                                                Color32::from_rgba_unmultiplied(0xCF, 0x6A, 0x78, 22),
                                                Color32::from_rgba_unmultiplied(0xCF, 0x6A, 0x78, 95),
                                                ROSE,
                                            )
                                        } else {
                                            (
                                                Color32::from_rgba_unmultiplied(0x58, 0xB8, 0x8A, 22),
                                                Color32::from_rgba_unmultiplied(0x58, 0xB8, 0x8A, 95),
                                                SAGE,
                                            )
                                        };
                                        egui::Frame::none()
                                            .fill(bg_c)
                                            .stroke(Stroke::new(1.0, stroke_c))
                                            .rounding(Rounding::same(8.0))
                                            .inner_margin(Margin::symmetric(12.0, 8.0))
                                            .show(ui, |ui| {
                                                ui.set_width(ui.available_width());
                                                ui.label(
                                                    RichText::new(&msg).size(11.5).color(text_c),
                                                );
                                            });
                                    } else if selected_installed && !busy {
                                        egui::Frame::none()
                                            .fill(Color32::from_rgba_unmultiplied(
                                                0x58, 0xB8, 0x8A, 18,
                                            ))
                                            .stroke(Stroke::new(
                                                1.0,
                                                Color32::from_rgba_unmultiplied(
                                                    0x58, 0xB8, 0x8A, 80,
                                                ),
                                            ))
                                            .rounding(Rounding::same(8.0))
                                            .inner_margin(Margin::symmetric(12.0, 8.0))
                                            .show(ui, |ui| {
                                                ui.set_width(ui.available_width());
                                                ui.label(
                                                    RichText::new(t(
                                                        lang,
                                                        "พร้อมใช้งานแล้ว กดปุ่ม \"เข้าสู่ KADENCE\" ด้านล่างเพื่อเริ่มได้เลย",
                                                        "All set! Click \"Launch KADENCE\" below to continue.",
                                                    ))
                                                    .size(11.5)
                                                    .color(SAGE),
                                                );
                                            });
                                    } else {
                                        ui.add_space(34.0);
                                    }

                                    ui.add_space(18.0);
                                    ui.horizontal(|ui| {
                                        if ui
                                            .add_enabled(
                                                !busy,
                                                egui::Button::new(
                                                    RichText::new(t(
                                                        lang,
                                                        "← ย้อนกลับ",
                                                        "← Back",
                                                    ))
                                                    .size(12.5)
                                                    .color(TEXT_SOFT),
                                                )
                                                .fill(ELEVATED)
                                                .stroke(Stroke::new(1.0, BORDER))
                                                .rounding(Rounding::same(8.0))
                                                .min_size(Vec2::new(92.0, 36.0)),
                                            )
                                            .clicked()
                                        {
                                            self.welcome_step = 1;
                                        }
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            let (launch_lbl, launch_fill, launch_fg) = if busy {
                                                (
                                                    t(lang, "กำลังติดตั้ง...", "Installing..."),
                                                    ELEVATED,
                                                    MUTED,
                                                )
                                            } else if selected_installed {
                                                (
                                                    t(
                                                        lang,
                                                        "เข้าสู่ KADENCE  →",
                                                        "Launch KADENCE  →",
                                                    ),
                                                    SAGE,
                                                    BG,
                                                )
                                            } else {
                                                (
                                                    t(
                                                        lang,
                                                        "ข้ามไปก่อน  →",
                                                        "Skip for now  →",
                                                    ),
                                                    ELEVATED,
                                                    TEXT_SOFT,
                                                )
                                            };
                                            if ui
                                                .add_enabled(
                                                    !busy,
                                                    egui::Button::new(
                                                        RichText::new(launch_lbl)
                                                            .font(FontId::new(
                                                                13.5,
                                                                FontFamily::Name(
                                                                    "MitrMedium".into(),
                                                                ),
                                                            ))
                                                            .color(launch_fg),
                                                    )
                                                    .fill(launch_fill)
                                                    .stroke(Stroke::new(
                                                        1.0,
                                                        if selected_installed && !busy {
                                                            SAGE
                                                        } else {
                                                            BORDER
                                                        },
                                                    ))
                                                    .rounding(Rounding::same(10.0))
                                                    .min_size(Vec2::new(168.0, 38.0)),
                                                )
                                                .clicked()
                                            {
                                                self.cfg.welcome_completed = true;
                                                self.show_welcome = false;
                                                save_config(&self.cfg);
                                            }
                                        });
                                    });
                                }
                            }
                        });
                });
            });
    }

    fn render_sidebar(&mut self, ctx: &egui::Context, selected_installed: bool, apo_live: bool) {
        let lang = self.lang();
        egui::SidePanel::left("sidebar")
            .exact_width(226.0)
            .resizable(false)
            .frame(
                egui::Frame::none()
                    .fill(SIDEBAR_BG)
                    .stroke(Stroke::new(1.0, BORDER))
                    .inner_margin(Margin::symmetric(16.0, 20.0)),
            )
            .show(ctx, |ui| {
                // Brand
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(APP_BRAND)
                            .font(FontId::new(20.0, FontFamily::Name("MitrMedium".into())))
                            .color(TEXT),
                    );
                    ui.label(RichText::new("STUDIO").size(10.0).color(GOLD));
                });

                ui.add_space(6.0);

                // Minimal status indicator
                let (status_label, status_color) = if apo_live {
                    (t(lang, "กำลังทำงานบนไมค์", "Live on Mic"), SAGE)
                } else if self.com_registered && selected_installed {
                    (t(lang, "พร้อมใช้ · รอแอปเปิดไมค์", "Ready · Waiting for app"), GOLD)
                } else {
                    (t(lang, "ยังไม่ติดตั้งบนไมค์", "Mic Not Installed"), MUTED)
                };
                ui.horizontal(|ui| {
                    let (rect, _) = ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
                    ui.painter().circle_filled(rect.center(), 3.2, status_color);
                    ui.label(RichText::new(status_label).size(11.5).color(TEXT_SOFT));
                });

                ui.add_space(18.0);

                // Library filters
                let all_count = self.cfg.clips.len();
                let fav_count = self.cfg.clips.iter().filter(|c| c.favorite).count();
                if sidebar_nav_item(
                    ui,
                    t(lang, "เสียงทั้งหมด", "All Sounds"),
                    all_count,
                    self.studio_clip_id.is_none() && self.filter == SidebarFilter::All,
                ) {
                    self.studio_clip_id = None;
                    self.filter = SidebarFilter::All;
                }
                ui.add_space(2.0);
                if sidebar_nav_item(
                    ui,
                    t(lang, "รายการโปรด", "Favorites"),
                    fav_count,
                    self.studio_clip_id.is_none() && self.filter == SidebarFilter::Favorites,
                ) {
                    self.studio_clip_id = None;
                    self.filter = SidebarFilter::Favorites;
                }

                ui.add_space(16.0);
                ui.label(
                    RichText::new(t(lang, "หมวดหมู่", "Categories"))
                        .size(11.0)
                        .color(MUTED),
                );
                ui.add_space(6.0);

                let cats = self.cfg.categories.clone();
                let mut remove_cat: Option<String> = None;
                let scroll_h = (ui.available_height() - 205.0).max(96.0);
                ScrollArea::vertical()
                    .id_salt("cat_scroll")
                    .max_height(scroll_h)
                    .show(ui, |ui| {
                        for cat in &cats {
                            let cnt = self
                                .cfg
                                .clips
                                .iter()
                                .filter(|c| c.category == *cat)
                                .count();
                            let active = self.studio_clip_id.is_none()
                                && self.filter == SidebarFilter::Category(cat.clone());
                            let resp = sidebar_nav_item_resp(ui, cat, cnt, active);
                            if resp.clicked() {
                                self.studio_clip_id = None;
                                self.filter = SidebarFilter::Category(cat.clone());
                            }
                            if resp.secondary_clicked() && cat != "ทั่วไป" {
                                remove_cat = Some(cat.clone());
                            }
                            ui.add_space(2.0);
                        }
                    });

                if let Some(del) = remove_cat {
                    self.cfg.categories.retain(|c| c != &del);
                    for clip in &mut self.cfg.clips {
                        if clip.category == del {
                            clip.category = "ทั่วไป".to_string();
                        }
                    }
                    if self.filter == SidebarFilter::Category(del) {
                        self.filter = SidebarFilter::All;
                    }
                    save_config(&self.cfg);
                }

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let edit = TextEdit::singleline(&mut self.new_category_name)
                        .hint_text(t(lang, "+ หมวดใหม่", "+ Category"))
                        .desired_width(148.0)
                        .margin(Margin::symmetric(9.0, 5.0));
                    let resp = ui.add(edit);
                    let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    if (enter || quiet_button(ui, "+", Vec2::new(28.0, 26.0)).clicked())
                        && !self.new_category_name.trim().is_empty()
                    {
                        let name = self.new_category_name.trim().to_string();
                        if !self.cfg.categories.iter().any(|c| c == &name) {
                            self.cfg.categories.push(name.clone());
                            save_config(&self.cfg);
                        }
                        self.studio_clip_id = None;
                        self.filter = SidebarFilter::Category(name);
                        self.new_category_name.clear();
                    }
                });

                // Bottom pinned utility area (inner card uses top_down so labels aren't inverted!)
                ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(t(lang, "คู่มือตั้งค่า Discord", "Discord Setup Guide"))
                                    .size(11.5)
                                    .color(MUTED),
                            )
                            .fill(Color32::TRANSPARENT)
                            .stroke(Stroke::new(1.0, BORDER))
                            .rounding(Rounding::same(8.0))
                            .min_size(Vec2::new(ui.available_width(), 30.0)),
                        )
                        .clicked()
                    {
                        self.show_discord_modal = true;
                    }

                    ui.add_space(8.0);

                    egui::Frame::none()
                        .fill(SURFACE)
                        .stroke(Stroke::new(1.0, BORDER))
                        .rounding(Rounding::same(10.0))
                        .inner_margin(Margin::symmetric(12.0, 10.0))
                        .show(ui, |ui| {
                            ui.with_layout(Layout::top_down(Align::LEFT), |ui| {
                                ui.set_width(ui.available_width());
                                let mic_name = self
                                    .selected_device()
                                    .map(|d| d.name.clone())
                                    .unwrap_or_else(|| "No Microphone".to_string());
                                ui.label(
                                    RichText::new(t(lang, "ไมโครโฟน", "Microphone"))
                                        .size(10.5)
                                        .color(MUTED),
                                );
                                ui.label(
                                    RichText::new(truncate_str(&mic_name, 23))
                                        .size(12.0)
                                        .color(TEXT),
                                );
                                ui.add_space(8.0);
                                let btn_bg = if selected_installed { ELEVATED } else { IVORY };
                                let btn_fg = if selected_installed { TEXT } else { BG };
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(if selected_installed {
                                                t(lang, "ตั้งค่า / คีย์ลัด", "Settings & Keys")
                                            } else {
                                                t(lang, "ติดตั้งเข้าไมค์ (1 คลิก)", "Install Mic (1-Click)")
                                            })
                                            .size(12.0)
                                            .color(btn_fg),
                                        )
                                        .fill(btn_bg)
                                        .stroke(Stroke::new(1.0, BORDER))
                                        .rounding(Rounding::same(7.0))
                                        .min_size(Vec2::new(ui.available_width(), 28.0)),
                                    )
                                    .clicked()
                                {
                                    self.show_settings_modal = true;
                                }
                            });
                        });
                });
            });
    }

    #[allow(clippy::too_many_arguments)]
    fn render_bottom_bar(
        &mut self,
        ctx: &egui::Context,
        active_name: Option<&str>,
        is_playing: bool,
        is_paused: bool,
        progress_ms: u32,
        duration_ms: u32,
        peak_level: f32,
    ) {
        let lang = self.lang();
        egui::TopBottomPanel::bottom("now_playing_bar")
            .frame(
                egui::Frame::none()
                    .fill(SURFACE)
                    .stroke(Stroke::new(1.0, BORDER))
                    .inner_margin(Margin {
                        left: 22.0,
                        right: 22.0,
                        top: 0.0,
                        bottom: 14.0,
                    }),
            )
            .show(ctx, |ui| {
                // Sleek top seek bar
                let bar_w = ui.available_width();
                let (bar_rect, bar_resp) =
                    ui.allocate_exact_size(Vec2::new(bar_w, 8.0), Sense::click_and_drag());
                let frac = if duration_ms > 0 {
                    (progress_ms as f32 / duration_ms as f32).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let track_rect = Rect::from_min_max(
                    Pos2::new(bar_rect.min.x, bar_rect.min.y + 2.0),
                    Pos2::new(bar_rect.max.x, bar_rect.min.y + 4.5),
                );
                ui.painter().rect_filled(track_rect, 2.0, ELEVATED);
                if frac > 0.0 {
                    let fill_rect = Rect::from_min_max(
                        track_rect.min,
                        Pos2::new(
                            track_rect.min.x + track_rect.width() * frac,
                            track_rect.max.y,
                        ),
                    );
                    ui.painter().rect_filled(fill_rect, 2.0, STEEL);
                }
                if (bar_resp.clicked() || bar_resp.dragged()) && is_playing && duration_ms > 0 {
                    if let Some(pos) = bar_resp.interact_pointer_pos() {
                        let f = ((pos.x - track_rect.min.x) / track_rect.width()).clamp(0.0, 1.0);
                        self.player.seek_fraction(f);
                    }
                }

                ui.add_space(8.0);
                let mut changed = false;

                // Row 1: Now playing + transport controls + status
                ui.horizontal(|ui| {
                    let (meter_rect, _) =
                        ui.allocate_exact_size(Vec2::new(4.0, 20.0), Sense::hover());
                    ui.painter().rect_filled(meter_rect, 2.0, ELEVATED);
                    let lvl = peak_level.clamp(0.0, 1.0);
                    if lvl > 0.01 {
                        let h = meter_rect.height() * lvl;
                        let fill = Rect::from_min_max(
                            Pos2::new(meter_rect.min.x, meter_rect.max.y - h),
                            meter_rect.max,
                        );
                        let col = if lvl > 0.92 { GOLD } else { SAGE };
                        ui.painter().rect_filled(fill, 2.0, col);
                    }

                    ui.add_space(6.0);
                    let title = active_name.unwrap_or(t(lang, "พร้อมเล่นเสียง", "Ready to play"));
                    ui.label(
                        RichText::new(truncate_str(title, 26))
                            .font(FontId::new(13.5, FontFamily::Name("MitrMedium".into())))
                            .color(if is_playing { TEXT } else { MUTED }),
                    );
                    if is_playing && duration_ms > 0 {
                        ui.label(
                            RichText::new(format!(
                                "{} / {}",
                                fmt_duration(progress_ms as f32 / 1000.0),
                                fmt_duration(duration_ms as f32 / 1000.0)
                            ))
                            .size(11.5)
                            .color(MUTED),
                        );
                    }

                    ui.add_space(12.0);

                    let pause_label = if is_paused {
                        t(lang, "เล่นต่อ", "Resume")
                    } else {
                        t(lang, "พัก", "Pause")
                    };
                    if pill_toggle(ui, pause_label, is_paused && is_playing).clicked() && is_playing
                    {
                        self.player.toggle_pause();
                    }

                    let stop_btn = egui::Button::new(
                        RichText::new(t(lang, "หยุด", "Stop"))
                            .size(12.0)
                            .color(if is_playing { ROSE } else { MUTED }),
                    )
                    .fill(ELEVATED)
                    .stroke(Stroke::new(1.0, BORDER))
                    .rounding(Rounding::same(7.0))
                    .min_size(Vec2::new(54.0, 26.0));
                    if ui.add(stop_btn).clicked() {
                        self.player.stop();
                        self.set_status(t(lang, "หยุดเสียงแล้ว", "Stopped"), false);
                    }

                    if pill_toggle(ui, t(lang, "วนซ้ำ", "Loop"), self.cfg.loop_mode).clicked() {
                        self.cfg.loop_mode = !self.cfg.loop_mode;
                        self.player.set_loop(self.cfg.loop_mode);
                        changed = true;
                    }

                    if pill_toggle(ui, t(lang, "เล่นซ้อน", "Overlap"), self.cfg.overlap_mode)
                        .clicked()
                    {
                        self.cfg.overlap_mode = !self.cfg.overlap_mode;
                        self.player.set_overlap(self.cfg.overlap_mode);
                        changed = true;
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let status_col = if self.status_is_error { ROSE } else { MUTED };
                        ui.label(
                            RichText::new(truncate_str(&self.status, 40))
                                .size(11.5)
                                .color(status_col),
                        );
                    });
                });

                ui.add_space(10.0);

                // Row 2: Dual sliders + switches
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;

                    ui.label(RichText::new(t(lang, "ไมค์", "Mic")).size(12.0).color(MUTED));
                    let mic_slider =
                        egui::Slider::new(&mut self.cfg.gain, 0.0..=1.5).show_value(false);
                    if ui.add_sized([104.0, 18.0], mic_slider).changed() {
                        self.player.set_mic_gain(self.cfg.gain);
                        changed = true;
                    }
                    ui.label(
                        RichText::new(format!("{:.0}%", self.cfg.gain * 100.0))
                            .size(11.5)
                            .color(TEXT_SOFT),
                    );

                    ui.label(
                        RichText::new(t(lang, "หูฟัง", "Monitor"))
                            .size(12.0)
                            .color(MUTED),
                    );
                    let mon_slider = egui::Slider::new(&mut self.cfg.monitor_gain, 0.0..=1.5)
                        .show_value(false);
                    if ui.add_sized([104.0, 18.0], mon_slider).changed() {
                        self.player.set_monitor_gain(self.cfg.monitor_gain);
                        changed = true;
                    }
                    ui.label(
                        RichText::new(format!("{:.0}%", self.cfg.monitor_gain * 100.0))
                            .size(11.5)
                            .color(TEXT_SOFT),
                    );

                    if ui
                        .checkbox(&mut self.cfg.inject_mic, t(lang, "ส่งเข้าไมค์", "To Mic"))
                        .changed()
                    {
                        self.player.set_inject_mic(self.cfg.inject_mic);
                        changed = true;
                    }
                    if ui
                        .checkbox(&mut self.cfg.monitor_local, t(lang, "ฟังเอง", "Monitor"))
                        .changed()
                    {
                        self.player.set_monitor_local(self.cfg.monitor_local);
                        changed = true;
                    }
                    if ui
                        .checkbox(
                            &mut self.cfg.mute_mic_while_playing,
                            t(lang, "Hi-Fi (ปิดไมค์ตอนเล่น)", "Hi-Fi (Pure File)"),
                        )
                        .changed()
                    {
                        self.player.set_mute_mic(self.cfg.mute_mic_while_playing);
                        changed = true;
                    }
                    if ui
                        .checkbox(
                            &mut self.cfg.normalize,
                            t(lang, "ปรับดังอัตโนมัติ", "Auto-Level"),
                        )
                        .changed()
                    {
                        changed = true;
                    }
                });

                if changed {
                    save_config(&self.cfg);
                }
            });
    }

    fn render_main_stage(
        &mut self,
        ctx: &egui::Context,
        active_id: Option<&str>,
        is_playing: bool,
        selected_installed: bool,
    ) {
        let lang = self.lang();
        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(BG).inner_margin(Margin::symmetric(26.0, 22.0)))
            .show(ctx, |ui| {
                // One-click onboarding banner when not installed
                if !selected_installed {
                    egui::Frame::none()
                        .fill(SURFACE)
                        .stroke(Stroke::new(1.0, BORDER))
                        .rounding(Rounding::same(12.0))
                        .inner_margin(Margin::symmetric(16.0, 12.0))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.vertical(|ui| {
                                    ui.label(
                                        RichText::new(t(
                                            lang,
                                            "พร้อมเริ่มใช้งานใน 1 คลิก",
                                            "Ready in 1 Click",
                                        ))
                                        .font(FontId::new(
                                            14.0,
                                            FontFamily::Name("MitrMedium".into()),
                                        ))
                                        .color(TEXT),
                                    );
                                    let mic_name = self
                                        .selected_device()
                                        .map(|d| d.name.clone())
                                        .unwrap_or_else(|| "Microphone".to_string());
                                    ui.label(
                                        RichText::new(format!("{mic_name}"))
                                            .size(12.0)
                                            .color(MUTED),
                                    );
                                });
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    let busy = self.awaiting_install_result.is_some();
                                    let btn = egui::Button::new(
                                        RichText::new(if busy {
                                            t(lang, "กำลังติดตั้ง...", "Installing...")
                                        } else {
                                            t(lang, "ติดตั้งอัตโนมัติ", "Install Engine")
                                        })
                                        .size(12.5)
                                        .color(BG),
                                    )
                                    .fill(IVORY)
                                    .rounding(Rounding::same(8.0))
                                    .min_size(Vec2::new(124.0, 32.0));
                                    if ui.add_enabled(!busy, btn).clicked() {
                                        self.launch_embedded_installer(true);
                                    }
                                });
                            });
                        });
                    ui.add_space(16.0);
                }

                // Active hotkey recording banner
                if self.recording_target.is_some() {
                    egui::Frame::none()
                        .fill(Color32::from_rgb(0x1B, 0x19, 0x15))
                        .stroke(Stroke::new(1.0, GOLD))
                        .rounding(Rounding::same(10.0))
                        .inner_margin(Margin::symmetric(14.0, 9.0))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(t(
                                        lang,
                                        "กำลังตั้งคีย์ลัด — กดปุ่มที่ต้องการบนคีย์บอร์ดได้เลย (กด Esc เพื่อยกเลิก)",
                                        "Listening for hotkey — press any key (Esc to cancel)",
                                    ))
                                    .size(12.5)
                                    .color(GOLD),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if quiet_button(
                                        ui,
                                        t(lang, "ยกเลิก", "Cancel"),
                                        Vec2::new(62.0, 24.0),
                                    )
                                    .clicked()
                                    {
                                        self.recording_target = None;
                                    }
                                });
                            });
                        });
                    ui.add_space(12.0);
                }

                // Section header + toolbar
                let visible_ids = self.filtered_clip_ids();
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(self.current_view_title())
                            .font(FontId::new(20.0, FontFamily::Name("MitrMedium".into())))
                            .color(TEXT),
                    );
                    ui.add_space(4.0);
                    let count_str = match lang {
                        Lang::Th => format!("·  {} รายการ", visible_ids.len()),
                        Lang::En => format!("·  {} items", visible_ids.len()),
                    };
                    ui.label(RichText::new(count_str).size(12.5).color(MUTED));

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(t(lang, "+ เพิ่มเสียง", "+ Add Sound"))
                                        .size(12.5)
                                        .color(BG),
                                )
                                .fill(IVORY)
                                .rounding(Rounding::same(8.0))
                                .min_size(Vec2::new(104.0, 32.0)),
                            )
                            .clicked()
                        {
                            if let Some(files) = rfd::FileDialog::new()
                                .add_filter("Audio", &["mp3", "wav", "ogg", "flac", "m4a", "aac"])
                                .pick_files()
                            {
                                self.add_paths(files);
                            }
                        }

                        if quiet_button(ui, t(lang, "สุ่มเล่น", "Shuffle"), Vec2::new(72.0, 32.0))
                            .clicked()
                        {
                            self.play_random_visible();
                        }

                        if quiet_button(ui, "Beep", Vec2::new(58.0, 32.0)).clicked() {
                            let target_rate = self.player.state.apo_mic_rate.load(Ordering::Acquire);
                            let rate = if target_rate >= 8_000 {
                                target_rate
                            } else {
                                DEFAULT_RATE
                            };
                            let clip = generate_beep("__beep__".into(), 440.0, 0.35, rate);
                            self.player.play(clip);
                            self.set_status("Beep 440 Hz", false);
                        }
                    });
                });

                ui.add_space(12.0);

                // Search bar + hint
                ui.horizontal(|ui| {
                    let search_edit = TextEdit::singleline(&mut self.search)
                        .hint_text(t(lang, "ค้นหาเสียง...", "Search sounds..."))
                        .desired_width(280.0)
                        .margin(Margin::symmetric(12.0, 7.0));
                    ui.add(search_edit);

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let hook_note = if self.hotkeys.is_active() {
                            t(
                                lang,
                                "ลากไฟล์มาวางได้ · คลิกขวาที่คีย์ลัดเพื่อล้าง",
                                "Drag & drop audio files · Right-click key to clear",
                            )
                        } else {
                            t(
                                lang,
                                "คีย์ลัดเบื้องหลังไม่ทำงาน",
                                "Global hotkeys inactive",
                            )
                        };
                        ui.label(RichText::new(hook_note).size(11.0).color(MUTED));
                    });
                });

                ui.add_space(14.0);

                if visible_ids.is_empty() {
                    egui::Frame::none()
                        .fill(SURFACE)
                        .stroke(Stroke::new(1.0, BORDER))
                        .rounding(Rounding::same(12.0))
                        .inner_margin(Margin::symmetric(24.0, 56.0))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.vertical_centered(|ui| {
                                ui.label(
                                    RichText::new(t(
                                        lang,
                                        "ยังไม่มีเสียงในหมวดนี้",
                                        "No sounds in this collection",
                                    ))
                                    .font(FontId::new(
                                        15.5,
                                        FontFamily::Name("MitrMedium".into()),
                                    ))
                                    .color(TEXT),
                                );
                                ui.add_space(6.0);
                                ui.label(
                                    RichText::new(t(
                                        lang,
                                        "กด '+ เพิ่มเสียง' หรือลากไฟล์ MP3, WAV, OGG, FLAC, M4A มาวางที่นี่ได้เลย",
                                        "Click '+ Add Sound' or drag MP3, WAV, OGG, FLAC, M4A files here",
                                    ))
                                    .size(12.0)
                                    .color(MUTED),
                                );
                            });
                        });
                    return;
                }

                // Refined List View
                let mut action_play: Option<String> = None;
                let mut action_stop = false;
                let mut action_toggle_fav: Option<String> = None;
                let mut action_studio: Option<String> = None;
                let mut action_remove: Option<String> = None;
                let mut action_clear_hk: Option<String> = None;
                let mut action_record_hk: Option<String> = None;

                ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for id in visible_ids {
                            let Some(clip) = self.cfg.clips.iter().find(|c| c.id == id).cloned()
                            else {
                                continue;
                            };
                            let playing_this = is_playing && active_id == Some(&id);
                            let is_rec = self.recording_target
                                == Some(RecordingTarget::Clip(id.clone()));

                            let row_fill = if playing_this { ELEVATED } else { SURFACE };
                            let row_stroke = if playing_this { STEEL } else { BORDER };

                            egui::Frame::none()
                                .fill(row_fill)
                                .stroke(Stroke::new(1.0, row_stroke))
                                .rounding(Rounding::same(10.0))
                                .inner_margin(Margin::symmetric(14.0, 10.0))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        let pbtn = egui::Button::new(
                                            RichText::new(if playing_this { "■" } else { "▶" })
                                                .size(11.5)
                                                .color(if playing_this { BG } else { TEXT }),
                                        )
                                        .fill(if playing_this { IVORY } else { ELEVATED })
                                        .stroke(Stroke::new(1.0, BORDER))
                                        .rounding(Rounding::same(8.0))
                                        .min_size(Vec2::splat(30.0));
                                        if ui.add(pbtn).clicked() {
                                            if playing_this {
                                                action_stop = true;
                                            } else {
                                                action_play = Some(id.clone());
                                            }
                                        }

                                        ui.add_space(4.0);

                                        let star_btn = egui::Button::new(
                                            RichText::new(if clip.favorite { "★" } else { "☆" })
                                                .size(14.0)
                                                .color(if clip.favorite { GOLD } else { MUTED }),
                                        )
                                        .frame(false)
                                        .min_size(Vec2::splat(24.0));
                                        if ui.add(star_btn).clicked() {
                                            action_toggle_fav = Some(id.clone());
                                        }

                                        ui.add_space(2.0);

                                        let title_resp = ui.add(
                                            egui::Label::new(
                                                RichText::new(&clip.name)
                                                    .font(FontId::new(
                                                        13.5,
                                                        FontFamily::Name("MitrMedium".into()),
                                                    ))
                                                    .color(TEXT),
                                            )
                                            .sense(Sense::click()),
                                        );
                                        if title_resp.clicked() {
                                            if playing_this {
                                                action_stop = true;
                                            } else {
                                                action_play = Some(id.clone());
                                            }
                                        }

                                        if matches!(
                                            self.filter,
                                            SidebarFilter::All | SidebarFilter::Favorites
                                        ) {
                                            ui.label(
                                                RichText::new(&clip.category)
                                                    .size(11.0)
                                                    .color(MUTED),
                                            );
                                        }
                                        if (clip.speed - 1.0).abs() > 0.05 {
                                            ui.label(
                                                RichText::new(format!("{:.1}x", clip.speed))
                                                    .size(11.0)
                                                    .color(STEEL),
                                            );
                                        }
                                        if clip.trim_start_sec > 0.05
                                            || clip.trim_end_sec > 0.05
                                            || clip.fade_in_sec > 0.05
                                            || clip.fade_out_sec > 0.05
                                        {
                                            ui.label(
                                                RichText::new("Studio")
                                                    .size(10.5)
                                                    .color(GOLD),
                                            );
                                        }

                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            let del = egui::Button::new(
                                                RichText::new("×").size(15.0).color(MUTED),
                                            )
                                            .frame(false)
                                            .min_size(Vec2::splat(26.0));
                                            if ui.add(del).clicked() {
                                                action_remove = Some(id.clone());
                                            }

                                            // Studio button (opens built-in Waveform Audio Studio!)
                                            if quiet_button(ui, "Studio", Vec2::new(56.0, 24.0))
                                                .clicked()
                                            {
                                                action_studio = Some(id.clone());
                                            }

                                            ui.add_space(4.0);

                                            let hk_text = if is_rec {
                                                t(lang, "กดปุ่ม...", "Press key...").to_string()
                                            } else {
                                                clip.hotkey
                                                    .map(|h| h.display())
                                                    .unwrap_or_else(|| {
                                                        t(lang, "+ ปุ่ม", "+ Key").into()
                                                    })
                                            };
                                            let has_hk = clip.hotkey.is_some();
                                            let hk_resp = hotkey_pill(ui, &hk_text, is_rec, has_hk);
                                            if hk_resp.clicked() {
                                                action_record_hk = Some(id.clone());
                                            } else if hk_resp.secondary_clicked() {
                                                action_clear_hk = Some(id.clone());
                                            }

                                            ui.add_space(8.0);
                                            ui.label(
                                                RichText::new(fmt_duration(clip.duration_sec))
                                                    .size(11.5)
                                                    .color(MUTED),
                                            );
                                        });
                                    });
                                });
                            ui.add_space(7.0);
                        }
                    });

                if action_stop {
                    self.player.stop();
                }
                if let Some(id) = action_play {
                    self.play_clip(&id);
                }
                if let Some(id) = action_toggle_fav {
                    if let Some(c) = self.cfg.clips.iter_mut().find(|c| c.id == id) {
                        c.favorite = !c.favorite;
                        save_config(&self.cfg);
                    }
                }
                if let Some(id) = action_studio {
                    self.open_studio(id);
                }
                if let Some(id) = action_record_hk {
                    self.start_recording(ctx, RecordingTarget::Clip(id));
                }
                if let Some(id) = action_clear_hk {
                    if let Some(c) = self.cfg.clips.iter_mut().find(|c| c.id == id) {
                        c.hotkey = None;
                        save_config(&self.cfg);
                        self.set_status(t(lang, "ล้างคีย์ลัดแล้ว", "Hotkey cleared"), false);
                    }
                }
                if let Some(id) = action_remove {
                    self.cfg.clips.retain(|c| c.id != id);
                    save_config(&self.cfg);
                }
            });
    }

    /// Built-in KADENCE Audio Studio: interactive waveform trim, fade in/out, speed, gain, WAV export.
    fn render_audio_studio(
        &mut self,
        ctx: &egui::Context,
        active_id: Option<&str>,
        is_playing: bool,
        progress_ms: u32,
        duration_ms: u32,
    ) {
        let Some(studio_id) = self.studio_clip_id.clone() else {
            return;
        };
        let Some(idx) = self.cfg.clips.iter().position(|c| c.id == studio_id) else {
            self.studio_clip_id = None;
            return;
        };

        let lang = self.lang();
        let categories = self.cfg.categories.clone();
        let playing_this = is_playing && active_id == Some(studio_id.as_str());
        let mut go_back = false;
        let mut play_preview = false;
        let mut stop_preview = false;
        let mut do_export = false;
        let mut delete_clip = false;
        let mut changed = false;

        let bars = self
            .studio_cache
            .as_ref()
            .map(|c| c.bars.clone())
            .unwrap_or_else(|| vec![0.2; 160]);
        let full_dur = self
            .studio_cache
            .as_ref()
            .map(|c| c.duration_sec)
            .unwrap_or(self.cfg.clips[idx].duration_sec)
            .max(0.2);

        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(BG).inner_margin(Margin::symmetric(26.0, 22.0)))
            .show(ctx, |ui| {
                // Top bar
                ui.horizontal(|ui| {
                    if quiet_button(ui, t(lang, "← กลับ", "← Back"), Vec2::new(72.0, 30.0))
                        .clicked()
                    {
                        go_back = true;
                    }
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("KADENCE STUDIO")
                            .font(FontId::new(15.0, FontFamily::Name("MitrMedium".into())))
                            .color(GOLD),
                    );
                    ui.label(
                        RichText::new(t(
                            lang,
                            "·  ลากเส้นสีทองบนคลื่นเสียงเพื่อตัดหัว-ท้ายได้เลย",
                            "·  Drag gold markers on waveform to trim",
                        ))
                        .size(11.5)
                        .color(MUTED),
                    );
                });

                ui.add_space(16.0);

                let clip = &mut self.cfg.clips[idx];

                // Clip name & category row
                ui.horizontal(|ui| {
                    ui.label(RichText::new(t(lang, "ชื่อเสียง", "Title")).size(12.0).color(MUTED));
                    if ui
                        .add(
                            TextEdit::singleline(&mut clip.name)
                                .desired_width(260.0)
                                .margin(Margin::symmetric(10.0, 6.0)),
                        )
                        .changed()
                    {
                        changed = true;
                    }
                    ui.add_space(12.0);
                    ui.label(
                        RichText::new(t(lang, "หมวดหมู่", "Category"))
                            .size(12.0)
                            .color(MUTED),
                    );
                    egui::ComboBox::from_id_salt("studio_cat")
                        .selected_text(&clip.category)
                        .width(140.0)
                        .show_ui(ui, |ui| {
                            for cat in &categories {
                                if ui.selectable_label(clip.category == *cat, cat).clicked() {
                                    clip.category = cat.clone();
                                    changed = true;
                                }
                            }
                        });
                });

                ui.add_space(16.0);

                // Interactive Waveform Canvas
                egui::Frame::none()
                    .fill(SURFACE)
                    .stroke(Stroke::new(1.0, BORDER))
                    .rounding(Rounding::same(14.0))
                    .inner_margin(Margin::symmetric(14.0, 14.0))
                    .show(ui, |ui| {
                        let w = ui.available_width();
                        let h = 148.0;
                        let (rect, resp) =
                            ui.allocate_exact_size(Vec2::new(w, h), Sense::click_and_drag());
                        let painter = ui.painter();

                        // Background + center hairline
                        painter.rect_filled(rect, 10.0, BG);
                        painter.line_segment(
                            [
                                Pos2::new(rect.min.x, rect.center().y),
                                Pos2::new(rect.max.x, rect.center().y),
                            ],
                            Stroke::new(1.0, Color32::from_rgb(0x18, 0x1B, 0x23)),
                        );

                        let eff_end = if clip.trim_end_sec > clip.trim_start_sec + 0.05 {
                            clip.trim_end_sec.min(full_dur)
                        } else {
                            full_dur
                        };
                        let start_frac = (clip.trim_start_sec / full_dur).clamp(0.0, 0.98);
                        let end_frac = (eff_end / full_dur).clamp(start_frac + 0.02, 1.0);
                        let start_x = rect.min.x + start_frac * rect.width();
                        let end_x = rect.min.x + end_frac * rect.width();

                        // Dragging logic for Trim Start / End markers
                        if resp.drag_started() || resp.clicked() {
                            if let Some(pos) = resp.interact_pointer_pos() {
                                let d_start = (pos.x - start_x).abs();
                                let d_end = (pos.x - end_x).abs();
                                self.studio_drag = Some(if d_start <= d_end {
                                    DragHandle::Start
                                } else {
                                    DragHandle::End
                                });
                            }
                        }
                        if resp.dragged() || resp.clicked() {
                            if let (Some(handle), Some(pos)) =
                                (self.studio_drag, resp.interact_pointer_pos())
                            {
                                let f = ((pos.x - rect.min.x) / rect.width()).clamp(0.0, 1.0);
                                let sec = f * full_dur;
                                match handle {
                                    DragHandle::Start => {
                                        clip.trim_start_sec = sec.clamp(0.0, (eff_end - 0.1).max(0.0));
                                        changed = true;
                                    }
                                    DragHandle::End => {
                                        let clamped = sec.clamp(clip.trim_start_sec + 0.1, full_dur);
                                        clip.trim_end_sec = if (full_dur - clamped).abs() < 0.08 {
                                            0.0
                                        } else {
                                            clamped
                                        };
                                        changed = true;
                                    }
                                }
                            }
                        }
                        if resp.drag_stopped() {
                            self.studio_drag = None;
                        }

                        // Draw waveform bars
                        let n = bars.len().max(1);
                        let step = rect.width() / n as f32;
                        let bar_w = (step * 0.62).max(1.5);
                        for (i, &amp) in bars.iter().enumerate() {
                            let bx = rect.min.x + (i as f32 + 0.5) * step;
                            let bh = (amp * (rect.height() * 0.78)).max(3.0);
                            let inside = bx >= start_x && bx <= end_x;
                            let col = if inside {
                                STEEL
                            } else {
                                Color32::from_rgb(0x28, 0x2D, 0x3A)
                            };
                            let bar = Rect::from_center_size(
                                Pos2::new(bx, rect.center().y),
                                Vec2::new(bar_w, bh),
                            );
                            painter.rect_filled(bar, 1.5, col);
                        }

                        // Dimmed masks outside trim window
                        if start_x > rect.min.x {
                            painter.rect_filled(
                                Rect::from_min_max(rect.min, Pos2::new(start_x, rect.max.y)),
                                0.0,
                                Color32::from_rgba_unmultiplied(0x08, 0x09, 0x0C, 130),
                            );
                        }
                        if end_x < rect.max.x {
                            painter.rect_filled(
                                Rect::from_min_max(Pos2::new(end_x, rect.min.y), rect.max),
                                0.0,
                                Color32::from_rgba_unmultiplied(0x08, 0x09, 0x0C, 130),
                            );
                        }

                        // Fade-in & Fade-out visual ramps
                        let active_dur = (eff_end - clip.trim_start_sec).max(0.1);
                        if clip.fade_in_sec > 0.02 {
                            let fw = ((clip.fade_in_sec / active_dur).min(0.5)) * (end_x - start_x);
                            painter.line_segment(
                                [
                                    Pos2::new(start_x, rect.max.y - 6.0),
                                    Pos2::new(start_x + fw, rect.min.y + 10.0),
                                ],
                                Stroke::new(1.5, Color32::from_rgba_unmultiplied(0xD4, 0xA9, 0x62, 160)),
                            );
                        }
                        if clip.fade_out_sec > 0.02 {
                            let fw = ((clip.fade_out_sec / active_dur).min(0.5)) * (end_x - start_x);
                            painter.line_segment(
                                [
                                    Pos2::new(end_x - fw, rect.min.y + 10.0),
                                    Pos2::new(end_x, rect.max.y - 6.0),
                                ],
                                Stroke::new(1.5, Color32::from_rgba_unmultiplied(0xD4, 0xA9, 0x62, 160)),
                            );
                        }

                        // Trim Start & End vertical gold markers
                        for (mx, lbl) in [
                            (start_x, format!("{:.1}s", clip.trim_start_sec)),
                            (end_x, format!("{:.1}s", eff_end)),
                        ] {
                            painter.line_segment(
                                [Pos2::new(mx, rect.min.y), Pos2::new(mx, rect.max.y)],
                                Stroke::new(2.0, GOLD),
                            );
                            let knob = Rect::from_center_size(
                                Pos2::new(mx, rect.min.y + 10.0),
                                Vec2::new(38.0, 16.0),
                            );
                            painter.rect_filled(knob, 4.0, GOLD);
                            painter.text(
                                knob.center(),
                                Align2::CENTER_CENTER,
                                lbl,
                                FontId::proportional(10.0),
                                BG,
                            );
                        }

                        // Live playhead line when previewing
                        if playing_this && duration_ms > 0 {
                            let pf = (progress_ms as f32 / duration_ms as f32).clamp(0.0, 1.0);
                            let px = start_x + pf * (end_x - start_x);
                            painter.line_segment(
                                [Pos2::new(px, rect.min.y), Pos2::new(px, rect.max.y)],
                                Stroke::new(1.5, IVORY),
                            );
                        }
                    });

                ui.add_space(16.0);

                // Studio Parameters Card (2 clean columns)
                egui::Frame::none()
                    .fill(SURFACE)
                    .stroke(Stroke::new(1.0, BORDER))
                    .rounding(Rounding::same(12.0))
                    .inner_margin(Margin::symmetric(18.0, 16.0))
                    .show(ui, |ui| {
                        ui.columns(2, |cols| {
                            // Column 1: Trim + Fade
                            cols[0].label(
                                RichText::new(t(lang, "ตัดแต่งช่วงเสียง & เฟด", "Trim & Fades"))
                                    .font(FontId::new(13.0, FontFamily::Name("MitrMedium".into())))
                                    .color(TEXT),
                            );
                            cols[0].add_space(8.0);

                            cols[0].horizontal(|ui| {
                                ui.label(
                                    RichText::new(t(lang, "ตัดเริ่ม", "Trim Start"))
                                        .size(12.0)
                                        .color(MUTED),
                                );
                                if ui
                                    .add(
                                        egui::Slider::new(
                                            &mut clip.trim_start_sec,
                                            0.0..=(full_dur - 0.1).max(0.0),
                                        )
                                        .show_value(false),
                                    )
                                    .changed()
                                {
                                    changed = true;
                                }
                                ui.label(
                                    RichText::new(format!("{:.1}s", clip.trim_start_sec))
                                        .size(11.5)
                                        .color(TEXT_SOFT),
                                );
                            });

                            cols[0].horizontal(|ui| {
                                ui.label(
                                    RichText::new(t(lang, "ตัดจบ", "Trim End"))
                                        .size(12.0)
                                        .color(MUTED),
                                );
                                if ui
                                    .add(
                                        egui::Slider::new(&mut clip.trim_end_sec, 0.0..=full_dur)
                                            .show_value(false),
                                    )
                                    .changed()
                                {
                                    changed = true;
                                }
                                let end_lbl = if clip.trim_end_sec <= 0.05 {
                                    t(lang, "จบไฟล์", "Full").to_string()
                                } else {
                                    format!("{:.1}s", clip.trim_end_sec)
                                };
                                ui.label(RichText::new(end_lbl).size(11.5).color(TEXT_SOFT));
                            });

                            cols[0].horizontal(|ui| {
                                ui.label(RichText::new("Fade In").size(12.0).color(MUTED));
                                if ui
                                    .add(
                                        egui::Slider::new(&mut clip.fade_in_sec, 0.0..=5.0)
                                            .show_value(false),
                                    )
                                    .changed()
                                {
                                    changed = true;
                                }
                                ui.label(
                                    RichText::new(format!("{:.1}s", clip.fade_in_sec))
                                        .size(11.5)
                                        .color(TEXT_SOFT),
                                );
                            });

                            cols[0].horizontal(|ui| {
                                ui.label(RichText::new("Fade Out").size(12.0).color(MUTED));
                                if ui
                                    .add(
                                        egui::Slider::new(&mut clip.fade_out_sec, 0.0..=5.0)
                                            .show_value(false),
                                    )
                                    .changed()
                                {
                                    changed = true;
                                }
                                ui.label(
                                    RichText::new(format!("{:.1}s", clip.fade_out_sec))
                                        .size(11.5)
                                        .color(TEXT_SOFT),
                                );
                            });

                            // Column 2: Gain + Speed
                            cols[1].label(
                                RichText::new(t(lang, "ความดัง & โทนความเร็ว", "Gain & Pitch / Speed"))
                                    .font(FontId::new(13.0, FontFamily::Name("MitrMedium".into())))
                                    .color(TEXT),
                            );
                            cols[1].add_space(8.0);

                            cols[1].horizontal(|ui| {
                                ui.label(
                                    RichText::new(t(lang, "ความดัง", "Gain"))
                                        .size(12.0)
                                        .color(MUTED),
                                );
                                if ui
                                    .add(
                                        egui::Slider::new(&mut clip.volume, 0.1..=2.0)
                                            .show_value(false),
                                    )
                                    .changed()
                                {
                                    changed = true;
                                }
                                ui.label(
                                    RichText::new(format!("{:.0}%", clip.volume * 100.0))
                                        .size(11.5)
                                        .color(TEXT_SOFT),
                                );
                            });

                            cols[1].horizontal(|ui| {
                                ui.label(
                                    RichText::new(t(lang, "ความเร็ว", "Speed"))
                                        .size(12.0)
                                        .color(MUTED),
                                );
                                if ui
                                    .add(
                                        egui::Slider::new(&mut clip.speed, 0.5..=2.0)
                                            .show_value(false),
                                    )
                                    .changed()
                                {
                                    changed = true;
                                }
                                ui.label(
                                    RichText::new(format!("{:.2}x", clip.speed))
                                        .size(11.5)
                                        .color(TEXT_SOFT),
                                );
                                if quiet_button(ui, "1x", Vec2::new(30.0, 22.0)).clicked() {
                                    clip.speed = 1.0;
                                    changed = true;
                                }
                            });

                            cols[1].add_space(8.0);
                            if quiet_button(
                                &mut cols[1],
                                t(lang, "รีเซ็ตค่าทั้งหมด", "Reset All Edits"),
                                Vec2::new(118.0, 28.0),
                            )
                            .clicked()
                            {
                                clip.volume = 1.0;
                                clip.speed = 1.0;
                                clip.trim_start_sec = 0.0;
                                clip.trim_end_sec = 0.0;
                                clip.fade_in_sec = 0.0;
                                clip.fade_out_sec = 0.0;
                                changed = true;
                            }
                        });
                    });

                ui.add_space(16.0);

                // Action row
                ui.horizontal(|ui| {
                    let preview_lbl = if playing_this {
                        t(lang, "■ หยุดฟัง", "■ Stop Preview")
                    } else {
                        t(lang, "▶ ทดสอบฟัง", "▶ Preview")
                    };
                    if ui
                        .add(
                            egui::Button::new(RichText::new(preview_lbl).size(13.0).color(BG))
                                .fill(IVORY)
                                .rounding(Rounding::same(8.0))
                                .min_size(Vec2::new(116.0, 34.0)),
                        )
                        .clicked()
                    {
                        if playing_this {
                            stop_preview = true;
                        } else {
                            play_preview = true;
                        }
                    }

                    if quiet_button(
                        ui,
                        t(lang, "บันทึกเป็นไฟล์ WAV", "Export WAV"),
                        Vec2::new(132.0, 34.0),
                    )
                    .clicked()
                    {
                        do_export = true;
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let del = egui::Button::new(
                            RichText::new(t(lang, "ลบเสียงนี้", "Delete Clip"))
                                .size(12.0)
                                .color(ROSE),
                        )
                        .fill(SURFACE)
                        .stroke(Stroke::new(1.0, BORDER))
                        .rounding(Rounding::same(8.0))
                        .min_size(Vec2::new(88.0, 34.0));
                        if ui.add(del).clicked() {
                            delete_clip = true;
                        }
                    });
                });
            });

        if changed {
            save_config(&self.cfg);
        }
        if stop_preview {
            self.player.stop();
        }
        if play_preview {
            self.play_clip(&studio_id);
        }
        if do_export {
            if let Some(entry) = self.cfg.clips.iter().find(|c| c.id == studio_id).cloned() {
                if let Some(dst) = rfd::FileDialog::new()
                    .set_file_name(format!("{}_edited.wav", entry.name))
                    .add_filter("WAV Audio", &["wav"])
                    .save_file()
                {
                    let opts = Self::clip_opts(&entry);
                    match export_edited_wav(
                        Path::new(&entry.path),
                        &dst,
                        DEFAULT_RATE,
                        self.cfg.normalize,
                        opts,
                    ) {
                        Ok(()) => self.set_status(
                            t(lang, "บันทึกไฟล์ WAV สำเร็จแล้ว", "Exported WAV successfully"),
                            false,
                        ),
                        Err(e) => self.set_status(format!("Export error: {e}"), true),
                    }
                }
            }
        }
        if delete_clip {
            self.cfg.clips.retain(|c| c.id != studio_id);
            save_config(&self.cfg);
            self.studio_clip_id = None;
        } else if go_back {
            self.studio_clip_id = None;
        }
    }

    /// Custom luxury dimmed modal for Settings (no clunky egui::Window chrome).
    fn render_settings_modal(&mut self, ctx: &egui::Context, selected_installed: bool) {
        if !self.show_settings_modal {
            return;
        }
        let lang = self.lang();
        let mut close_req = false;
        let mut trigger_install: Option<bool> = None;
        let mut record_req: Option<RecordingTarget> = None;
        let mut reopen_welcome = false;

        let close_backdrop = render_luxury_modal(
            ctx,
            "settings_modal",
            t(lang, "ตั้งค่าไมโครโฟน & ระบบ", "Microphone & System Settings"),
            500.0,
            |ui| {
                ui.label(
                    RichText::new(t(lang, "ไมโครโฟนปลายทาง (Windows APO)", "Target Microphone (Windows APO)"))
                        .font(FontId::new(13.0, FontFamily::Name("MitrMedium".into())))
                        .color(TEXT),
                );
                ui.add_space(6.0);

                ui.horizontal(|ui| {
                    let current_label = self
                        .selected_device()
                        .map(|d| d.name.clone())
                        .unwrap_or_else(|| "No Microphone".to_string());
                    egui::ComboBox::from_id_salt("modal_mic_sel")
                        .selected_text(RichText::new(current_label).size(12.5).color(TEXT))
                        .width(366.0)
                        .show_ui(ui, |ui| {
                            let mut picked = None;
                            for dev in &self.devices {
                                let suffix = if dev.apo_installed { "  ✓" } else { "" };
                                let label = format!("{}{}", dev.name, suffix);
                                let is_sel = self
                                    .cfg
                                    .selected_mic_guid
                                    .as_deref()
                                    .map(|g| g.eq_ignore_ascii_case(&dev.guid))
                                    .unwrap_or(false);
                                if ui.selectable_label(is_sel, label).clicked() {
                                    picked = Some(dev.guid.clone());
                                }
                            }
                            if let Some(g) = picked {
                                self.cfg.selected_mic_guid = Some(g);
                                save_config(&self.cfg);
                            }
                        });
                    if quiet_button(ui, t(lang, "รีเฟรช", "Refresh"), Vec2::new(68.0, 28.0))
                        .clicked()
                    {
                        self.refresh_devices();
                    }
                });

                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    let busy = self.awaiting_install_result.is_some();
                    let inst = egui::Button::new(
                        RichText::new(if busy {
                            t(lang, "กำลังดำเนินการ...", "Working...")
                        } else if selected_installed {
                            t(lang, "ติดตั้งซ้ำ (1 คลิก)", "Reinstall (1-Click)")
                        } else {
                            t(lang, "ติดตั้งเข้าไมค์ (1 คลิก)", "Install Engine (1-Click)")
                        })
                        .size(12.5)
                        .color(BG),
                    )
                    .fill(IVORY)
                    .rounding(Rounding::same(8.0))
                    .min_size(Vec2::new(150.0, 32.0));
                    if ui.add_enabled(!busy, inst).clicked() {
                        trigger_install = Some(true);
                    }

                    if selected_installed {
                        let rm = egui::Button::new(
                            RichText::new(t(lang, "ถอนการติดตั้ง", "Uninstall"))
                                .size(12.5)
                                .color(ROSE),
                        )
                        .fill(ELEVATED)
                        .stroke(Stroke::new(1.0, BORDER))
                        .rounding(Rounding::same(8.0))
                        .min_size(Vec2::new(108.0, 32.0));
                        if ui.add_enabled(!busy, rm).clicked() {
                            trigger_install = Some(false);
                        }
                    }
                });

                ui.add_space(16.0);
                draw_divider(ui);
                ui.add_space(12.0);

                ui.label(
                    RichText::new(t(
                        lang,
                        "คีย์ลัดระบบ (คลิกเพื่อตั้ง · คลิกขวาเพื่อล้าง)",
                        "Global Hotkeys (Click to bind · Right-click to clear)",
                    ))
                    .font(FontId::new(13.0, FontFamily::Name("MitrMedium".into())))
                    .color(TEXT),
                );
                ui.add_space(8.0);

                for (label, target, current_text, bound) in [
                    (
                        t(lang, "ปุ่มหยุดเสียงทั้งหมด", "Stop All Sounds"),
                        RecordingTarget::Stop,
                        self.cfg
                            .stop_hotkey
                            .map(|h| h.display())
                            .unwrap_or_else(|| t(lang, "+ ปุ่ม", "+ Key").into()),
                        self.cfg.stop_hotkey.is_some(),
                    ),
                    (
                        t(lang, "ปุ่มสุ่มเล่นในหมวดปัจจุบัน", "Shuffle Current Category"),
                        RecordingTarget::Random,
                        self.cfg
                            .random_hotkey
                            .map(|h| h.display())
                            .unwrap_or_else(|| t(lang, "+ ปุ่ม", "+ Key").into()),
                        self.cfg.random_hotkey.is_some(),
                    ),
                    (
                        t(
                            lang,
                            "Auto Push-to-Talk (กดค้างให้ตอนยิงเสียง)",
                            "Auto Push-to-Talk Key",
                        ),
                        RecordingTarget::Ptt,
                        self.cfg
                            .ptt_vk
                            .map(vk_label)
                            .unwrap_or_else(|| t(lang, "ปิด", "Off").into()),
                        self.cfg.ptt_vk.is_some(),
                    ),
                ] {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(label).size(12.5).color(TEXT_SOFT));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let rec = self.recording_target.as_ref() == Some(&target);
                            let txt = if rec {
                                t(lang, "กดปุ่ม...", "Press key...").to_string()
                            } else {
                                current_text
                            };
                            let r = hotkey_pill(ui, &txt, rec, bound);
                            if r.clicked() {
                                record_req = Some(target.clone());
                            } else if r.secondary_clicked() {
                                match target {
                                    RecordingTarget::Stop => self.cfg.stop_hotkey = None,
                                    RecordingTarget::Random => self.cfg.random_hotkey = None,
                                    RecordingTarget::Ptt => {
                                        self.cfg.ptt_vk = None;
                                        self.player.set_ptt_vk(None);
                                    }
                                    RecordingTarget::Clip(_) => {}
                                }
                                save_config(&self.cfg);
                            }
                        });
                    });
                    ui.add_space(6.0);
                }

                ui.add_space(10.0);
                draw_divider(ui);
                ui.add_space(12.0);

                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(t(lang, "ภาษา", "Language"))
                            .size(12.5)
                            .color(TEXT_SOFT),
                    );
                    if pill_toggle(ui, "ไทย", self.cfg.language == Lang::Th).clicked() {
                        self.cfg.language = Lang::Th;
                        save_config(&self.cfg);
                    }
                    if pill_toggle(ui, "EN", self.cfg.language == Lang::En).clicked() {
                        self.cfg.language = Lang::En;
                        save_config(&self.cfg);
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if quiet_button(
                            ui,
                            t(lang, "เปิดหน้า Welcome", "Replay Welcome"),
                            Vec2::new(118.0, 28.0),
                        )
                        .clicked()
                        {
                            reopen_welcome = true;
                            close_req = true;
                        }
                    });
                });
            },
        );

        if let Some(t_req) = record_req {
            self.start_recording(ctx, t_req);
        }
        if let Some(inst) = trigger_install {
            self.launch_embedded_installer(inst);
        }
        if reopen_welcome {
            self.show_welcome = true;
            self.welcome_step = 0;
            self.started_at = Instant::now();
        }
        if close_backdrop || close_req {
            self.show_settings_modal = false;
        }
    }

    /// Custom luxury dimmed modal for Discord setup guide (replaces ugly egui::Window!).
    fn render_discord_modal(&mut self, ctx: &egui::Context) {
        if !self.show_discord_modal {
            return;
        }
        let lang = self.lang();
        let closed = render_luxury_modal(
            ctx,
            "discord_modal",
            t(
                lang,
                "ตั้งค่า Discord ให้เสียงใสเหมือนต้นฉบับ",
                "Discord Audio Setup Guide",
            ),
            460.0,
            |ui| {
                ui.label(
                    RichText::new(t(
                        lang,
                        "ไปที่ Discord → Settings (รูปฟันเฟือง) → Voice & Video แล้วปิด 3 จุดนี้:",
                        "Open Discord → Settings → Voice & Video and disable these 3 filters:",
                    ))
                    .size(12.5)
                    .color(TEXT_SOFT),
                );
                ui.add_space(14.0);

                for (num, title, desc) in [
                    (
                        "01",
                        "Noise Suppression  →  None",
                        t(
                            lang,
                            "กัน AI (Krisp) คิดว่าเสียงเพลงหรือมีมเป็นเสียงรบกวนแล้วตัดทิ้ง",
                            "Prevents Krisp AI from filtering out music and sound effects",
                        ),
                    ),
                    (
                        "02",
                        "Echo Cancellation  →  Off",
                        t(
                            lang,
                            "กัน Discord ลบเสียงเอฟเฟกต์ออกตอนคุณเปิดโหมด 'ฟังเอง'",
                            "Prevents Discord from cancelling your soundboard while monitoring",
                        ),
                    ),
                    (
                        "03",
                        "Automatic Gain Control  →  Off",
                        t(
                            lang,
                            "กัน Discord เร่งหรือกดความดังเสียงเอฟเฟกต์ขึ้นลงเองจนแตก",
                            "Keeps clip loudness consistent without sudden distortion",
                        ),
                    ),
                ] {
                    egui::Frame::none()
                        .fill(BG)
                        .stroke(Stroke::new(1.0, BORDER))
                        .rounding(Rounding::same(10.0))
                        .inner_margin(Margin::symmetric(14.0, 10.0))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(num)
                                        .font(FontId::new(
                                            13.0,
                                            FontFamily::Name("MitrMedium".into()),
                                        ))
                                        .color(GOLD),
                                );
                                ui.add_space(6.0);
                                ui.vertical(|ui| {
                                    ui.label(
                                        RichText::new(title)
                                            .font(FontId::new(
                                                13.0,
                                                FontFamily::Name("MitrMedium".into()),
                                            ))
                                            .color(TEXT),
                                    );
                                    ui.label(RichText::new(desc).size(11.5).color(MUTED));
                                });
                            });
                        });
                    ui.add_space(8.0);
                }
            },
        );
        if closed {
            self.show_discord_modal = false;
        }
    }
}

/// Renders a refined frameless Dark Minimal modal with a dimmed backdrop.
/// Returns `true` if the user closed the modal (via × button, Esc, or backdrop click).
fn render_luxury_modal(
    ctx: &egui::Context,
    id: &str,
    title: &str,
    width: f32,
    add_contents: impl FnOnce(&mut egui::Ui),
) -> bool {
    let mut closed = false;
    let screen = ctx.screen_rect();

    // Dimmed full-window backdrop
    Area::new(Id::new(format!("{id}_scrim")))
        .order(Order::Middle)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let (rect, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
            ui.painter().rect_filled(
                rect,
                0.0,
                Color32::from_rgba_unmultiplied(0x05, 0x06, 0x09, 185),
            );
            if resp.clicked() {
                closed = true;
            }
        });

    // Centered luxury modal card
    Area::new(Id::new(format!("{id}_card")))
        .order(Order::Foreground)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            egui::Frame::none()
                .fill(SURFACE)
                .stroke(Stroke::new(1.0, BORDER))
                .rounding(Rounding::same(16.0))
                .shadow(egui::epaint::Shadow {
                    offset: Vec2::new(0.0, 14.0),
                    blur: 32.0,
                    spread: 0.0,
                    color: Color32::from_rgba_unmultiplied(0, 0, 0, 140),
                })
                .inner_margin(Margin::symmetric(24.0, 22.0))
                .show(ui, |ui| {
                    ui.set_width(width);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(title)
                                .font(FontId::new(16.0, FontFamily::Name("MitrMedium".into())))
                                .color(TEXT),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let x_btn = egui::Button::new(
                                RichText::new("×").size(18.0).color(MUTED),
                            )
                            .fill(ELEVATED)
                            .stroke(Stroke::new(1.0, BORDER))
                            .rounding(Rounding::same(8.0))
                            .min_size(Vec2::splat(28.0));
                            if ui.add(x_btn).clicked() {
                                closed = true;
                            }
                        });
                    });

                    ui.add_space(12.0);
                    draw_divider(ui);
                    ui.add_space(14.0);

                    add_contents(ui);
                });
        });

    closed
}

fn draw_divider(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, BORDER);
}

fn sidebar_nav_item(ui: &mut egui::Ui, label: &str, count: usize, active: bool) -> bool {
    sidebar_nav_item_resp(ui, label, count, active).clicked()
}

fn sidebar_nav_item_resp(
    ui: &mut egui::Ui,
    label: &str,
    count: usize,
    active: bool,
) -> egui::Response {
    let desired = Vec2::new(ui.available_width(), 32.0);
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());
    let bg = if active {
        ELEVATED
    } else if resp.hovered() {
        SURFACE
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, Rounding::same(8.0), bg);
    if active {
        ui.painter()
            .rect_stroke(rect, Rounding::same(8.0), Stroke::new(1.0, BORDER));
    }
    let text_col = if active { TEXT } else { TEXT_SOFT };
    ui.painter().text(
        Pos2::new(rect.min.x + 11.0, rect.center().y),
        Align2::LEFT_CENTER,
        truncate_str(label, 18),
        FontId::proportional(13.0),
        text_col,
    );
    ui.painter().text(
        Pos2::new(rect.max.x - 11.0, rect.center().y),
        Align2::RIGHT_CENTER,
        count.to_string(),
        FontId::proportional(11.0),
        MUTED,
    );
    resp
}

fn pill_toggle(ui: &mut egui::Ui, text: &str, active: bool) -> egui::Response {
    ui.add(
        egui::Button::new(
            RichText::new(text)
                .size(12.0)
                .color(if active { BG } else { TEXT_SOFT }),
        )
        .fill(if active { IVORY } else { ELEVATED })
        .stroke(Stroke::new(1.0, if active { IVORY } else { BORDER }))
        .rounding(Rounding::same(7.0))
        .min_size(Vec2::new(56.0, 26.0)),
    )
}

fn truncate_str(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

fn fmt_duration(sec: f32) -> String {
    let total = sec.round().max(0.0) as u32;
    let m = total / 60;
    let s = total % 60;
    format!("{m}:{s:02}")
}

fn quiet_button(ui: &mut egui::Ui, label: &str, min_size: Vec2) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(label).size(12.0).color(TEXT_SOFT))
            .fill(SURFACE)
            .stroke(Stroke::new(1.0, BORDER))
            .rounding(Rounding::same(8.0))
            .min_size(min_size),
    )
}

fn hotkey_pill(ui: &mut egui::Ui, text: &str, recording: bool, bound: bool) -> egui::Response {
    let (fill, stroke, fg) = if recording {
        (GOLD, GOLD, BG)
    } else if bound {
        (ELEVATED, STEEL, TEXT)
    } else {
        (BG, BORDER, MUTED)
    };
    ui.add(
        egui::Button::new(RichText::new(text).size(11.5).color(fg))
            .fill(fill)
            .stroke(Stroke::new(1.0, stroke))
            .rounding(Rounding::same(7.0))
            .min_size(Vec2::new(66.0, 24.0)),
    )
}

fn install_mitr_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    fonts
        .font_data
        .insert("Mitr".to_owned(), FontData::from_static(MITR_REGULAR));
    fonts
        .font_data
        .insert("MitrMedium".to_owned(), FontData::from_static(MITR_MEDIUM));
    fonts
        .families
        .entry(FontFamily::Proportional)
        .or_default()
        .insert(0, "Mitr".to_owned());
    fonts
        .families
        .entry(FontFamily::Name("MitrMedium".into()))
        .or_default()
        .push("MitrMedium".to_owned());
    fonts
        .families
        .entry(FontFamily::Name("MitrMedium".into()))
        .or_default()
        .push("Mitr".to_owned());
    ctx.set_fonts(fonts);
}

fn apply_dark_minimal_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = SURFACE;
    visuals.panel_fill = BG;
    visuals.extreme_bg_color = BG;
    visuals.window_rounding = Rounding::same(14.0);
    visuals.window_stroke = Stroke::new(1.0, BORDER);
    visuals.widgets.inactive.bg_fill = ELEVATED;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER);
    visuals.widgets.inactive.rounding = Rounding::same(8.0);
    visuals.widgets.hovered.bg_fill = ELEVATED;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, STEEL);
    visuals.widgets.active.bg_fill = STEEL;
    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(0x7D, 0x95, 0xC4, 0x45);
    visuals.selection.stroke = Stroke::new(1.0, STEEL);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    ctx.set_visuals(visuals);
}

#[cfg(windows)]
fn shell_execute_runas_hidden(exe: &Path, params: &str, workdir: &Path) -> Result<(), String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
    use windows_core::PCWSTR;

    fn wide(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    let op = wide(OsStr::new("runas"));
    let file = wide(exe.as_os_str());
    let args = wide(OsStr::new(params));
    let dir = wide(workdir.as_os_str());
    let h = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(op.as_ptr()),
            PCWSTR(file.as_ptr()),
            PCWSTR(args.as_ptr()),
            PCWSTR(dir.as_ptr()),
            SW_HIDE,
        )
    };
    if (h.0 as isize) <= 32 {
        Err(format!("ShellExecuteW code {}", h.0 as isize))
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
fn shell_execute_runas_hidden(_exe: &Path, _params: &str, _workdir: &Path) -> Result<(), String> {
    Err("Windows only".to_string())
}
