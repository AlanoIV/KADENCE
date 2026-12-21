//! Persistent JSON library & settings stored at `%LOCALAPPDATA%\FreeSoundpad\library.json`.

use crate::hotkeys::Hotkey;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

fn default_category() -> String {
    "ทั่วไป".to_string()
}

fn default_categories() -> Vec<String> {
    vec![
        "ทั่วไป".to_string(),
        "มีม".to_string(),
        "เพลง".to_string(),
        "เกม".to_string(),
    ]
}

fn default_one() -> f32 {
    1.0
}

fn default_monitor_gain() -> f32 {
    0.45
}

fn default_country() -> String {
    "Thailand".to_string()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Lang {
    #[default]
    Th,
    En,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ClipEntry {
    pub id: String,
    pub name: String,
    pub path: String,
    pub hotkey: Option<Hotkey>,
    pub duration_sec: f32,
    #[serde(default = "default_category")]
    pub category: String,
    #[serde(default)]
    pub favorite: bool,
    #[serde(default = "default_one")]
    pub volume: f32,
    #[serde(default)]
    pub trim_start_sec: f32,
    #[serde(default)]
    pub trim_end_sec: f32,
    #[serde(default = "default_one")]
    pub speed: f32,
    #[serde(default)]
    pub fade_in_sec: f32,
    #[serde(default)]
    pub fade_out_sec: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AppConfig {
    pub clips: Vec<ClipEntry>,
    #[serde(default = "default_categories")]
    pub categories: Vec<String>,
    pub gain: f32,
    #[serde(default = "default_monitor_gain")]
    pub monitor_gain: f32,
    pub normalize: bool,
    pub inject_mic: bool,
    pub monitor_local: bool,
    pub mute_mic_while_playing: bool,
    #[serde(default)]
    pub overlap_mode: bool,
    #[serde(default)]
    pub loop_mode: bool,
    pub stop_hotkey: Option<Hotkey>,
    #[serde(default)]
    pub random_hotkey: Option<Hotkey>,
    #[serde(default)]
    pub ptt_vk: Option<u32>,
    pub selected_mic_guid: Option<String>,
    #[serde(default)]
    pub language: Lang,
    #[serde(default = "default_country")]
    pub country: String,
    #[serde(default)]
    pub welcome_completed: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            clips: Vec::new(),
            categories: default_categories(),
            gain: 0.90,
            monitor_gain: default_monitor_gain(),
            normalize: true,
            inject_mic: true,
            monitor_local: true,
            mute_mic_while_playing: true,
            overlap_mode: false,
            loop_mode: false,
            stop_hotkey: Some(Hotkey {
                vk: 0x1B, // Esc
                ctrl: true,
                alt: false,
                shift: false,
            }),
            random_hotkey: None,
            ptt_vk: None,
            selected_mic_guid: None,
            language: Lang::Th,
            country: default_country(),
            welcome_completed: false,
        }
    }
}

pub fn config_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("FreeSoundpad").join("library.json")
}

pub fn load_config() -> AppConfig {
    let path = config_path();
    let Ok(raw) = std::fs::read_to_string(path) else {
        return AppConfig::default();
    };
    let mut cfg: AppConfig = serde_json::from_str(&raw).unwrap_or_default();
    if cfg.categories.is_empty() {
        cfg.categories = default_categories();
    }
    cfg
}

pub fn save_config(cfg: &AppConfig) {
    let path = config_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(cfg) {
        let _ = std::fs::write(path, json);
    }
}
