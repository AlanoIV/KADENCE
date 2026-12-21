# KADENCE

**Precision Soundboard & Audio Studio for Windows · 100% Pure Rust · Free Forever**

KADENCE injects audio directly into your real Windows microphone via a User-mode **Windows Capture APO** — no Virtual Audio Cable required, no 10-clip demo limits, and distributed as a **single portable `KADENCE.exe`** (embeds the APO engine + 1-click installer/uninstaller).

## Features
- **Single-File Portable App:** Just download and run `KADENCE.exe` — 1-click microphone engine setup and clean uninstall built in.
- **Hi-Fi Audio Engine:** 48 kHz 32-bit float pipeline, Lanczos-3 windowed-sinc resampler, soft-knee limiter with `-1.4 dB` headroom, proper stereo-to-mono downmix, and **Hi-Fi Pure File mode** (mutes room mic noise while playing).
- **Built-in KADENCE Audio Studio:** Real waveform viewer with draggable Start/End trim handles, Fade In / Fade Out, Speed/Pitch (`0.5x–2.0x`), per-clip volume, and 16-bit stereo WAV export.
- **Pro Soundboard Controls:** Categories, Favorites (`★`), global hotkeys (`WH_KEYBOARD_LL`), Multi-Voice Overlap, Loop, Shuffle, Seek bar, independent Mic vs Monitor volume sliders, and Auto Push-to-Talk sync.
- **Dark Minimal UI (TH / EN):** Clean Obsidian/Graphite theme with embedded Mitr font and animated Welcome onboarding.

## Quick Start (Windows 10 / 11 x64)
1. Download `KADENCE-vX.Y.Z-win64.zip` from the [Releases](../../releases) page and extract `KADENCE.exe`.
2. Double-click `KADENCE.exe` and complete the Welcome setup (Language/Region → **1-Click Install** on your primary microphone).
   > **Windows SmartScreen note:** Because this free open-source build is unsigned, Windows may show *"Windows protected your PC"* on first run. Click **More info → Run anyway**, or build directly from source below.
3. Drag and drop `.mp3`, `.wav`, `.ogg`, `.flac`, `.m4a`, or `.aac` files into KADENCE, assign hotkeys, and play.

## Recommended Discord Settings (for clearest sound)
In **Discord → Settings → Voice & Video**, disable voice filters that suppress music/SFX:
- **Noise Suppression (Krisp):** `None`
- **Echo Cancellation:** `Off`
- **Automatic Gain Control:** `Off`
- *(Optional)* Set your voice channel bitrate to **96 kbps** or higher.

## Uninstall
Open **Settings → Audio Engine** inside KADENCE and click **Uninstall** to restore your microphone's original Windows `FxProperties` backup and remove the APO DLL cleanly.

## Build from Source
Requires [Rust (MSVC toolchain)](https://rustup.rs/) on Windows x64:

```powershell
# 1. Build the Capture APO DLL first (embedded into KADENCE.exe)
cargo build --release -p apo_dll
New-Item -ItemType Directory -Force dist | Out-Null
Copy-Item target\release\free_soundpad_apo.dll dist\free_soundpad_apo.dll -Force

# 2. Run all tests
cargo test --workspace

# 3. Build single-file KADENCE.exe
cargo build --release -p app
Copy-Item target\release\freesoundpad.exe dist\KADENCE.exe -Force
```

## Architecture
- `crates/shared_ring` — File-backed lock-free SPSC ring buffer (`C:\ProgramData\FreeSoundpad\ring.shm`), soft-knee limiter, and WASAPI capture device enumeration.
- `crates/apo_dll` — COM User-mode Capture APO (`IAudioProcessingObject`, `IAudioProcessingObjectConfiguration`, `IAudioProcessingObjectRT`, `IAudioSystemEffects`, `IAudioSystemEffects2`).
- `crates/apo_installer` — Elevated APO registration, safe `FxProperties` backup/restore, and `Audiosrv` restart handler.
- `crates/app` — KADENCE desktop app (`eframe`/`egui`), `symphonia` decoder, Lanczos-3 resampler, `cpal` local monitor, global hotkeys, and Audio Studio.

## License
[MIT](LICENSE)
