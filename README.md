<p align="center">
  <img src="assets/banner.svg" alt="KADENCE - Precision Soundboard & Audio Studio" width="100%"/>
</p>

<p align="center">
  <a href="https://github.com/AlanoIV/KADENCE/releases/latest">
    <img src="https://img.shields.io/github/v/release/AlanoIV/KADENCE?style=for-the-badge&color=58B88A&labelColor=14171E" alt="Latest Release"/>
  </a>
  <img src="https://img.shields.io/badge/Platform-Windows%2010%20%2F%2011%20x64-7D95C4?style=for-the-badge&labelColor=14171E" alt="Windows 10/11 x64"/>
  <img src="https://img.shields.io/badge/Built%20With-100%25%20Rust-D4A962?style=for-the-badge&labelColor=14171E" alt="100% Rust"/>
  <img src="https://img.shields.io/badge/License-MIT-E6E8EE?style=for-the-badge&labelColor=14171E" alt="MIT License"/>
</p>

<p align="center">
  <a href="https://github.com/AlanoIV/KADENCE/releases/latest">
    <img src="https://img.shields.io/badge/%E2%AC%87%20%20Download%20KADENCE%20(Windows%20x64)-Free%20%C2%B7%20Single%20File%20.exe-58B88A?style=for-the-badge&labelColor=0B0C0F" alt="Download KADENCE"/>
  </a>
</p>

<p align="center">
  <a href="#why-kadence">Why KADENCE</a> •
  <a href="#preview">UI &amp; Studio Preview</a> •
  <a href="#features">Features</a> •
  <a href="#quick-start">Quick Start</a> •
  <a href="#discord-settings">Discord Settings</a> •
  <a href="#build-from-source">Build from Source</a>
</p>

---

## Why KADENCE?

**KADENCE** is a free, open-source, 100% Rust soundboard and audio studio for Windows. Like Soundpad, it injects audio directly into your **real microphone** using a native User-mode **Windows Capture APO** — no Virtual Audio Cable needed, no 10-clip / 10-play demo limits, and packed into a **single portable `KADENCE.exe`**.

| Feature | Soundpad Demo | Soundpad (Paid) | KADENCE (Free) |
| :--- | :---: | :---: | :---: |
| Direct mic injection (no Virtual Cable) | ✓ | ✓ | ✓ |
| Unlimited clips &amp; unlimited plays | — | ✓ | ✓ |
| Single portable `.exe` (embedded 1-click installer) | — | — | ✓ |
| Built-in Audio Studio (Waveform Trim, Fade, WAV Export) | — | ✓ | ✓ |
| Independent **Mic** vs **Self Monitor** volume sliders | — | — | ✓ |
| Multi-Voice Overlap + Shuffle + Loop + Live Seek | — | — | ✓ |
| Hi-Fi Lanczos-3 Resampler + Soft Limiter + Pure File Mode | — | — | ✓ |
| Speed &amp; Pitch adjustment (`0.5x – 2.0x`) | — | — | ✓ |
| Global Hotkeys (`WH_KEYBOARD_LL`) + Auto Push-to-Talk | ✓ | ✓ | ✓ |
| 100% Open Source (MIT) | — | — | ✓ |

---

## Preview

<p align="center">
  <img src="assets/ui-preview.svg" alt="KADENCE Main Interface and Built-in Audio Studio" width="100%"/>
</p>

### 1-Click Official Onboarding
<p align="center">
  <img src="assets/welcome-preview.svg" alt="KADENCE 3-Step Onboarding Flow" width="100%"/>
</p>

---

## Features

### Hi-Fi Audio Engine (Studio-Grade Mic Pipeline)
- **48 kHz 32-bit Float Pipeline:** Streams uncompressed float PCM straight into Windows Audio (`audiodg.exe`) with zero virtual cables.
- **Lanczos-3 Windowed-Sinc Resampler:** Cleanly converts `44.1 kHz` music/SFX to `48 kHz` with anti-aliasing so highs stay crisp.
- **Transparent Soft-Knee Limiter (`-1.4 dB` headroom):** Prevents harsh digital clipping during loud peaks or overlapping clips.
- **Proper Stereo → Mono Downmix:** Averages `(L + R) / 2` on mono microphones instead of dropping the right channel.
- **Hi-Fi Pure File Mode:** One-click toggle to mute room/fan noise from your physical mic while a sound is playing.

### Built-in KADENCE Audio Studio
- **Interactive Waveform Editor:** Drag champagne-gold Start/End handles to trim clips non-destructively with a live playhead.
- **Fade In / Fade Out:** Smooth linear fades in seconds.
- **Speed &amp; Pitch (`0.5x – 2.0x`) + Per-Clip Volume (`10% – 200%`).**
- **16-bit Stereo WAV Export:** Save your trimmed &amp; edited audio directly to disk.

### Pro Soundboard &amp; Hotkeys
- **Drag &amp; Drop Support:** `.mp3`, `.wav`, `.ogg`, `.flac`, `.m4a`, `.aac`.
- **Categories &amp; Favorites (`★`):** Organize clips into custom categories with instant search.
- **Global Low-Level Hotkeys:** Works even while playing fullscreen games, with Auto Push-to-Talk key sync.
- **Dual Volume Mixer:** Separate sliders for what your friends hear (**Mic**) and what you hear (**Self**).
- **Bilingual Dark Minimal UI:** Switch between **English** and **ไทย (Thai)** anytime with embedded Mitr typography.

---

## How It Works

```mermaid
flowchart LR
    A["Audio File<br/>MP3 / WAV / FLAC / M4A"] --> B["KADENCE Engine<br/>Lanczos-3 Resampler + Soft Limiter"]
    B --> C["Lock-Free Shared Ring<br/>48 kHz 32-bit Float PCM"]
    C --> D["Windows Capture APO<br/>audiodg.exe"]
    D --> E["Discord · Games · OBS"]
```

---

## Quick Start

1. **Download:** Grab `KADENCE-vX.Y.Z-win64.zip` (or `KADENCE.exe`) from the [**Latest Release**](https://github.com/AlanoIV/KADENCE/releases/latest).
2. **Run:** Extract and double-click `KADENCE.exe`.
   > **Windows SmartScreen Note:** Because this free open-source release is not signed with a paid commercial certificate, Windows may display *"Windows protected your PC"* on first launch. Click **More info → Run anyway** (or verify against `SHA256SUMS.txt` / build from source below).
3. **1-Click Setup:** Follow the Welcome screen (Language/Region → **1-Click Install** on your microphone) and wait for **`✓ Installed & Verified`**.
4. **Play:** Drag audio files into KADENCE, assign hotkeys, and start playing!

---

## Discord Settings

Discord's voice filters are designed for human speech and will muffle music or sound effects on *any* soundboard (including paid Soundpad). For **~95% original file clarity**, set these in **Discord → Settings → Voice &amp; Video**:

| Setting in Discord | Recommended Value | Why |
| :--- | :--- | :--- |
| **Noise Suppression (Krisp)** | `None` | Stops AI from filtering out music/SFX as background noise |
| **Echo Cancellation** | `Off` | Prevents Discord from cancelling audio when local monitor is on |
| **Automatic Gain Control (AGC)** | `Off` | Keeps volume steady without pumping or distortion |
| **Voice Channel Bitrate** | `96 kbps+` | Higher bitrate preserves crisp highs (64 kbps sounds thin) |

---

## Uninstall

Open **Settings → Audio Engine** inside KADENCE and click **Uninstall**. This automatically restores your microphone's original Windows `FxProperties` backup, restarts Windows Audio, and removes the APO DLL cleanly.

---

## Build from Source

Requires [Rust (MSVC toolchain)](https://rustup.rs/) on Windows 10/11 x64:

```powershell
# 1. Build the Windows Capture APO DLL first (embedded into KADENCE.exe)
cargo build --release -p apo_dll
New-Item -ItemType Directory -Force dist | Out-Null
Copy-Item target\release\free_soundpad_apo.dll dist\free_soundpad_apo.dll -Force

# 2. Run all workspace unit tests
cargo test --workspace

# 3. Build single-file portable KADENCE.exe
cargo build --release -p app
Copy-Item target\release\freesoundpad.exe dist\KADENCE.exe -Force
```

## Architecture
- `crates/shared_ring` — File-backed lock-free SPSC ring buffer, soft-knee limiter, stereo→mono downmix, and WASAPI capture device enumeration.
- `crates/apo_dll` — COM User-mode Capture APO (`IAudioProcessingObject`, `IAudioProcessingObjectConfiguration`, `IAudioProcessingObjectRT`, `IAudioSystemEffects`, `IAudioSystemEffects2`).
- `crates/apo_installer` — Elevated APO registration, safe `FxProperties` backup/restore, and `Audiosrv` restart handler.
- `crates/app` — KADENCE desktop app (`eframe`/`egui`), `symphonia` decoder, Lanczos-3 resampler, `cpal` monitor, global hotkeys, and Audio Studio.

---

## License

Released under the [MIT License](LICENSE).
