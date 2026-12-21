//! Lock-free SPSC ring buffer and shared Windows helpers for FreeSoundpad.
//!
//! Uses a file-backed memory mapping (`C:\ProgramData\FreeSoundpad\ring.shm`)
//! with no `Global\` kernel name so a non-admin UI process in Session 1 and
//! `audiodg.exe` (`LOCAL SERVICE`) in Session 0 share the exact same physical
//! pages coherently through the Windows Cache Manager.
//!
//! ponytail: fixed 48 kHz stereo capacity (2 seconds). Upgrade to a shared
//! dynamic-format ring if a mic runs above 48 kHz stereo.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

pub const CLSID_FREE_SOUNDPAD_APO_U128: u128 = 0xB7E2F910_4D3A_4C1B_9F2A_8E5D1C0B7A42;
pub const CLSID_FREE_SOUNDPAD_APO_STR: &str = "{B7E2F910-4D3A-4C1B-9F2A-8E5D1C0B7A42}";

pub const APO_INSTALL_DIR: &str = r"C:\Program Files\FreeSoundpad";
pub const APO_INSTALL_DLL_PATH: &str = r"C:\Program Files\FreeSoundpad\free_soundpad_apo.dll";
pub const PROGRAM_DATA_DIR: &str = r"C:\ProgramData\FreeSoundpad";
pub const SHARED_RING_FILE_PATH: &str = r"C:\ProgramData\FreeSoundpad\ring.shm";

pub const RING_MAGIC: u32 = 0x3150_5346; // 'FSP1'
pub const RING_CAPACITY_SAMPLES: usize = 48_000 * 2 * 2; // 2s of 48kHz stereo f32

/// Transparent soft-knee limiter: completely linear below 0.85 (-1.4 dBFS),
/// smoothly saturates peaks above 0.85 toward 0.99 to prevent harsh digital hard-clipping.
#[inline]
pub fn soft_limit(x: f32) -> f32 {
    const KNEE: f32 = 0.85;
    const RANGE: f32 = 0.14; // ceiling = 0.99
    let a = x.abs();
    if a <= KNEE {
        x
    } else {
        let limited = KNEE + RANGE * ((a - KNEE) / RANGE).tanh();
        limited.copysign(x)
    }
}

#[repr(C)]
pub struct SharedAudioHeader {
    pub magic: u32,
    pub sample_rate: u32,
    pub channels: u32,
    pub capacity_samples: u32,
    pub write_pos: AtomicU64,
    pub read_pos: AtomicU64,
    /// Stored as `f32::to_bits()` for lock-free updates (`0.0 ..= 2.0`).
    pub gain_bits: AtomicU32,
    /// `1` = inject enabled, `0` = bypass.
    pub active: AtomicU32,
    /// `0` = mix mic + clip, `1` = replace mic with clip while clip plays.
    pub mute_mic_while_playing: AtomicU32,
    /// Set to `1` by producer to request consumer flush pending samples on RT thread.
    pub clear_requested: AtomicU32,
    /// Negotiated mic sample rate written by the APO in `LockForProcess`.
    pub apo_mic_rate: AtomicU32,
    /// Negotiated mic channel count written by the APO in `LockForProcess`.
    pub apo_mic_channels: AtomicU32,
    /// Incremented by the APO on every `APOProcess` call so the UI sees live status.
    pub apo_heartbeat: AtomicU64,
}

#[repr(C)]
pub struct SharedAudioBuffer {
    pub header: SharedAudioHeader,
    pub samples: [f32; RING_CAPACITY_SAMPLES],
}

impl SharedAudioBuffer {
    pub fn init(&mut self, sample_rate: u32, channels: u32) {
        self.header.magic = RING_MAGIC;
        self.header.sample_rate = sample_rate;
        self.header.channels = channels.max(1);
        self.header.capacity_samples = RING_CAPACITY_SAMPLES as u32;
        self.header.write_pos.store(0, Ordering::Relaxed);
        self.header.read_pos.store(0, Ordering::Relaxed);
        self.header.gain_bits.store(1.0f32.to_bits(), Ordering::Relaxed);
        self.header.active.store(1, Ordering::Relaxed);
        self.header.mute_mic_while_playing.store(0, Ordering::Relaxed);
        self.header.clear_requested.store(0, Ordering::Relaxed);
        self.header.apo_mic_rate.store(0, Ordering::Relaxed);
        self.header.apo_mic_channels.store(0, Ordering::Relaxed);
        self.header.apo_heartbeat.store(0, Ordering::Relaxed);
    }

    pub fn set_active(&self, on: bool) {
        self.header.active.store(u32::from(on), Ordering::Release);
    }

    pub fn is_active(&self) -> bool {
        self.header.active.load(Ordering::Acquire) != 0
    }

    pub fn set_gain(&self, gain: f32) {
        self.header
            .gain_bits
            .store(gain.clamp(0.0, 2.0).to_bits(), Ordering::Relaxed);
    }

    pub fn gain(&self) -> f32 {
        f32::from_bits(self.header.gain_bits.load(Ordering::Relaxed))
    }

    pub fn set_mute_mic_while_playing(&self, mute: bool) {
        self.header
            .mute_mic_while_playing
            .store(u32::from(mute), Ordering::Release);
    }

    pub fn mute_mic_while_playing(&self) -> bool {
        self.header.mute_mic_while_playing.load(Ordering::Acquire) != 0
    }

    /// Ask all RT consumers to drop any queued samples cleanly on their next callback.
    /// Uses a monotonic epoch so multiple concurrent APO instances each see the clear.
    pub fn request_clear(&self) {
        self.header.clear_requested.fetch_add(1, Ordering::Release);
    }

    /// Producer-side immediate flush (safe when consumer is inactive or in tests).
    pub fn clear_immediate(&mut self) {
        let w = self.header.write_pos.load(Ordering::Acquire);
        self.header.read_pos.store(w, Ordering::Release);
        self.header.clear_requested.store(0, Ordering::Release);
    }

    pub fn available_samples(&self) -> usize {
        let w = self.header.write_pos.load(Ordering::Acquire);
        let r = self.header.read_pos.load(Ordering::Acquire);
        w.saturating_sub(r) as usize
    }

    pub fn has_pending_frames(&self) -> bool {
        if !self.is_active() || self.header.clear_requested.load(Ordering::Acquire) != 0 {
            return false;
        }
        let src_ch = self.header.channels as usize;
        src_ch > 0 && self.available_samples() >= src_ch
    }

    pub fn record_apo_format(&self, sample_rate: u32, channels: u32) {
        self.header.apo_mic_rate.store(sample_rate, Ordering::Release);
        self.header.apo_mic_channels.store(channels, Ordering::Release);
    }

    pub fn bump_heartbeat(&self) {
        self.header.apo_heartbeat.fetch_add(1, Ordering::Relaxed);
    }

    pub fn apo_heartbeat(&self) -> u64 {
        self.header.apo_heartbeat.load(Ordering::Acquire)
    }

    pub fn apo_mic_rate(&self) -> u32 {
        self.header.apo_mic_rate.load(Ordering::Acquire)
    }

    pub fn apo_mic_channels(&self) -> u32 {
        self.header.apo_mic_channels.load(Ordering::Acquire)
    }

    /// Producer (UI app): push interleaved f32 PCM samples into the SPMC broadcast ring.
    /// The ring holds 2 seconds of 48 kHz stereo audio and the producer paces at real-time 10 ms ticks.
    pub fn write(&mut self, data: &[f32]) -> usize {
        if data.is_empty() {
            return 0;
        }
        let cap = self.header.capacity_samples as u64;
        if cap == 0 {
            return 0;
        }
        let w = self.header.write_pos.load(Ordering::Relaxed);
        let to_write = data.len().min(cap as usize);
        for (i, &sample) in data.iter().take(to_write).enumerate() {
            self.samples[((w + i as u64) % cap) as usize] = sample;
        }
        self.header
            .write_pos
            .store(w + to_write as u64, Ordering::Release);
        to_write
    }

    /// Multi-consumer RT mix: each APO instance keeps its own `cursor_pos` and `seen_clear_epoch`
    /// so concurrent capture streams (e.g. Discord + Windows sound meter) never steal each other's samples.
    pub fn mix_into_cursor(
        &self,
        mic_buffer: &mut [f32],
        frame_count: usize,
        mic_channels: usize,
        buffer_was_silent: bool,
        cursor_pos: &AtomicU64,
        seen_clear_epoch: &AtomicU32,
    ) -> bool {
        let w = self.header.write_pos.load(Ordering::Acquire);
        let epoch = self.header.clear_requested.load(Ordering::Acquire);
        if seen_clear_epoch.load(Ordering::Relaxed) != epoch {
            seen_clear_epoch.store(epoch, Ordering::Relaxed);
            cursor_pos.store(w, Ordering::Relaxed);
            self.header.read_pos.store(w, Ordering::Relaxed);
            return false;
        }
        if mic_channels == 0 || frame_count == 0 || !self.is_active() {
            return false;
        }
        let src_ch = self.header.channels as usize;
        if src_ch == 0 {
            return false;
        }
        let cap = self.header.capacity_samples as u64;
        if cap == 0 {
            return false;
        }

        let mut r = cursor_pos.load(Ordering::Relaxed);
        if r == u64::MAX || r > w || w.saturating_sub(r) > cap {
            // First attach or stream lagged past ring capacity: jump to live write head.
            cursor_pos.store(w, Ordering::Relaxed);
            self.header.read_pos.store(w, Ordering::Relaxed);
            return false;
        }

        let avail_frames = (w.saturating_sub(r) / src_ch as u64) as usize;
        let frames_to_mix = frame_count.min(avail_frames);
        if frames_to_mix == 0 {
            return false;
        }

        let gain = self.gain();
        let replace = buffer_was_silent || self.mute_mic_while_playing();

        if buffer_was_silent {
            let total = (frame_count * mic_channels).min(mic_buffer.len());
            mic_buffer[..total].fill(0.0);
        }

        for f in 0..frames_to_mix {
            let base = r + (f * src_ch) as u64;
            for c in 0..mic_channels {
                let raw = if mic_channels == 1 && src_ch >= 2 {
                    let l = self.samples[(base % cap) as usize];
                    let ri = self.samples[((base + 1) % cap) as usize];
                    0.5 * (l + ri)
                } else {
                    let sc = if c < src_ch { c } else { 0 };
                    self.samples[((base + sc as u64) % cap) as usize]
                };
                let injected = raw * gain;
                let idx = f * mic_channels + c;
                if idx < mic_buffer.len() {
                    mic_buffer[idx] = if replace {
                        soft_limit(injected)
                    } else {
                        soft_limit(mic_buffer[idx] + injected)
                    };
                }
            }
        }

        r += (frames_to_mix * src_ch) as u64;
        cursor_pos.store(r, Ordering::Relaxed);
        self.header.read_pos.store(r, Ordering::Relaxed);
        true
    }

    /// Consumer (real-time APO thread in `audiodg.exe`): mix in-place with clamp.
    ///
    /// Returns `true` if any soundboard samples were actually written into `mic_buffer`
    /// (when `buffer_was_silent == true`, caller should flip `u32BufferFlags` to `BUFFER_VALID`).
    /// Zero allocations, zero locks.
    pub fn mix_into(
        &self,
        mic_buffer: &mut [f32],
        frame_count: usize,
        mic_channels: usize,
        buffer_was_silent: bool,
    ) -> bool {
        if self.header.clear_requested.swap(0, Ordering::AcqRel) != 0 {
            let w = self.header.write_pos.load(Ordering::Acquire);
            self.header.read_pos.store(w, Ordering::Release);
            return false;
        }
        if mic_channels == 0 || frame_count == 0 || !self.is_active() {
            return false;
        }
        let src_ch = self.header.channels as usize;
        if src_ch == 0 {
            return false;
        }
        let cap = self.header.capacity_samples as u64;
        if cap == 0 {
            return false;
        }
        let r = self.header.read_pos.load(Ordering::Relaxed);
        let w = self.header.write_pos.load(Ordering::Acquire);
        let avail_frames = (w.saturating_sub(r) / src_ch as u64) as usize;
        let frames_to_mix = frame_count.min(avail_frames);
        if frames_to_mix == 0 {
            return false;
        }

        let gain = self.gain();
        let replace = buffer_was_silent || self.mute_mic_while_playing();

        if buffer_was_silent {
            let total = (frame_count * mic_channels).min(mic_buffer.len());
            mic_buffer[..total].fill(0.0);
        }

        for f in 0..frames_to_mix {
            let base = r + (f * src_ch) as u64;
            for c in 0..mic_channels {
                let raw = if mic_channels == 1 && src_ch >= 2 {
                    let l = self.samples[(base % cap) as usize];
                    let ri = self.samples[((base + 1) % cap) as usize];
                    0.5 * (l + ri)
                } else {
                    let sc = if c < src_ch { c } else { 0 };
                    self.samples[((base + sc as u64) % cap) as usize]
                };
                let injected = raw * gain;
                let idx = f * mic_channels + c;
                if idx < mic_buffer.len() {
                    mic_buffer[idx] = if replace {
                        soft_limit(injected)
                    } else {
                        soft_limit(mic_buffer[idx] + injected)
                    };
                }
            }
        }

        self.header
            .read_pos
            .store(r + (frames_to_mix * src_ch) as u64, Ordering::Release);
        true
    }
}

#[cfg(windows)]
pub mod win {
    use super::*;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use windows_core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, SetEndOfFile, SetFilePointerEx, FILE_ATTRIBUTE_NORMAL, FILE_BEGIN,
        FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, OPEN_ALWAYS, OPEN_EXISTING,
    };
    use windows::Win32::System::Memory::{
        CreateFileMappingW, MapViewOfFile, UnmapViewOfFile, FILE_MAP_ALL_ACCESS,
        MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE,
    };

    fn to_wide(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    pub struct SharedRingFile {
        file: HANDLE,
        mapping: HANDLE,
        view: MEMORY_MAPPED_VIEW_ADDRESS,
    }

    unsafe impl Send for SharedRingFile {}
    unsafe impl Sync for SharedRingFile {}

    impl SharedRingFile {
        /// Create or open a file-backed shared ring buffer (UI app, installer, tests).
        pub fn open_or_create(
            path: &Path,
            sample_rate: u32,
            channels: u32,
        ) -> windows_core::Result<Self> {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            Self::open_internal(path, true, sample_rate, channels)
        }

        /// Open an existing file-backed shared ring buffer (APO inside `audiodg.exe`).
        pub fn open_existing(path: &Path) -> windows_core::Result<Self> {
            Self::open_internal(path, false, 48_000, 2)
        }

        fn open_internal(
            path: &Path,
            create: bool,
            sample_rate: u32,
            channels: u32,
        ) -> windows_core::Result<Self> {
            unsafe {
                let wide_path = to_wide(path.as_os_str());
                let disposition = if create { OPEN_ALWAYS } else { OPEN_EXISTING };
                let file = CreateFileW(
                    PCWSTR(wide_path.as_ptr()),
                    FILE_GENERIC_READ.0 | FILE_GENERIC_WRITE.0,
                    FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                    None,
                    disposition,
                    FILE_ATTRIBUTE_NORMAL,
                    None,
                )?;

                let size = std::mem::size_of::<SharedAudioBuffer>();
                if create {
                    let mut new_pos = 0i64;
                    if SetFilePointerEx(file, size as i64, Some(&mut new_pos), FILE_BEGIN).is_err()
                        || SetEndOfFile(file).is_err()
                    {
                        let _ = CloseHandle(file);
                        return Err(windows_core::Error::from_thread());
                    }
                }

                let mapping = match CreateFileMappingW(
                    file,
                    None,
                    PAGE_READWRITE,
                    (size >> 32) as u32,
                    (size & 0xFFFF_FFFF) as u32,
                    PCWSTR::null(),
                ) {
                    Ok(h) => h,
                    Err(e) => {
                        let _ = CloseHandle(file);
                        return Err(e);
                    }
                };

                let view = MapViewOfFile(mapping, FILE_MAP_ALL_ACCESS, 0, 0, size);
                if view.Value.is_null() {
                    let err = windows_core::Error::from_thread();
                    let _ = CloseHandle(mapping);
                    let _ = CloseHandle(file);
                    return Err(err);
                }

                let ring = Self {
                    file,
                    mapping,
                    view,
                };
                let buf = &mut *(ring.view.Value as *mut SharedAudioBuffer);
                if buf.header.magic != RING_MAGIC {
                    if create {
                        buf.init(sample_rate, channels);
                    } else {
                        return Err(windows_core::Error::from_thread());
                    }
                }
                Ok(ring)
            }
        }

        pub fn buffer(&self) -> &SharedAudioBuffer {
            unsafe { &*(self.view.Value as *const SharedAudioBuffer) }
        }

        pub fn buffer_mut(&mut self) -> &mut SharedAudioBuffer {
            unsafe { &mut *(self.view.Value as *mut SharedAudioBuffer) }
        }
    }

    impl Drop for SharedRingFile {
        fn drop(&mut self) {
            unsafe {
                if !self.view.Value.is_null() {
                    let _ = UnmapViewOfFile(self.view);
                }
                if !self.mapping.is_invalid() {
                    let _ = CloseHandle(self.mapping);
                }
                if !self.file.is_invalid() {
                    let _ = CloseHandle(self.file);
                }
            }
        }
    }
}

#[cfg(windows)]
pub mod devices {
    use super::*;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use windows_core::{GUID, PCWSTR};
    use windows::Win32::Foundation::{PROPERTYKEY, WIN32_ERROR};
    use windows::Win32::Media::Audio::{
        eCapture, eConsole, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
    };
    use windows::Win32::System::Com::StructuredStorage::PropVariantClear;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED,
        STGM_READ,
    };
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ,
        REG_MULTI_SZ, REG_SZ, REG_VALUE_TYPE,
    };

    const PKEY_DEVICE_FRIENDLY_NAME: PROPERTYKEY = PROPERTYKEY {
        fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
        pid: 14,
    };

    pub const FX_COMPOSITE_SFX_VALUE: &str = "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},13";
    pub const FX_SINGLE_SFX_VALUE: &str = "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},5";

    #[derive(Clone, Debug)]
    pub struct CaptureDeviceInfo {
        pub guid: String,
        pub endpoint_id: String,
        pub name: String,
        pub is_default: bool,
        pub apo_installed: bool,
    }

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }

    fn extract_guid(endpoint_id: &str) -> String {
        if let Some(pos) = endpoint_id.rfind(".{") {
            endpoint_id[pos + 1..].to_string()
        } else {
            endpoint_id.to_string()
        }
    }

    fn device_name(device: &IMMDevice) -> String {
        unsafe {
            let Ok(store) = device.OpenPropertyStore(STGM_READ) else {
                return "Unknown Microphone".to_string();
            };
            let Ok(mut pv) = store.GetValue(&PKEY_DEVICE_FRIENDLY_NAME) else {
                return "Unknown Microphone".to_string();
            };
            let name = pv.to_string();
            let _ = PropVariantClear(&mut pv);
            if name.trim().is_empty() {
                "Unknown Microphone".to_string()
            } else {
                name
            }
        }
    }

    fn read_fx_has_our_apo(guid: &str) -> bool {
        let subkey = format!(
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Capture\{guid}\FxProperties"
        );
        let wide_sub = to_wide(&subkey);
        let target = CLSID_FREE_SOUNDPAD_APO_STR.to_ascii_lowercase();
        unsafe {
            let mut hkey = HKEY::default();
            if RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(wide_sub.as_ptr()),
                None,
                KEY_READ,
                &mut hkey,
            ) != WIN32_ERROR(0)
            {
                return false;
            }
            let found = query_reg_strings(hkey, FX_COMPOSITE_SFX_VALUE)
                .into_iter()
                .chain(query_reg_strings(hkey, FX_SINGLE_SFX_VALUE))
                .any(|s| s.to_ascii_lowercase() == target);
            let _ = RegCloseKey(hkey);
            found
        }
    }

    unsafe fn query_reg_strings(hkey: HKEY, value_name: &str) -> Vec<String> {
        let wide_name = to_wide(value_name);
        let mut reg_type = REG_VALUE_TYPE::default();
        let mut byte_len = 0u32;
        if RegQueryValueExW(
            hkey,
            PCWSTR(wide_name.as_ptr()),
            None,
            Some(&mut reg_type),
            None,
            Some(&mut byte_len),
        ) != WIN32_ERROR(0)
            || byte_len == 0
        {
            return Vec::new();
        }
        let mut buf = vec![0u8; byte_len as usize];
        if RegQueryValueExW(
            hkey,
            PCWSTR(wide_name.as_ptr()),
            None,
            Some(&mut reg_type),
            Some(buf.as_mut_ptr()),
            Some(&mut byte_len),
        ) != WIN32_ERROR(0)
        {
            return Vec::new();
        }
        let u16s: Vec<u16> = buf[..byte_len as usize]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        if reg_type == REG_MULTI_SZ {
            u16s.split(|&c| c == 0)
                .filter(|s| !s.is_empty())
                .map(String::from_utf16_lossy)
                .collect()
        } else if reg_type == REG_SZ {
            let trimmed = u16s.split(|&c| c == 0).next().unwrap_or(&[]);
            if trimmed.is_empty() {
                Vec::new()
            } else {
                vec![String::from_utf16_lossy(trimmed)]
            }
        } else {
            Vec::new()
        }
    }

    pub fn enumerate_capture_devices() -> Vec<CaptureDeviceInfo> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let Ok(enumerator): windows_core::Result<IMMDeviceEnumerator> =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
            else {
                return Vec::new();
            };

            let default_id = enumerator
                .GetDefaultAudioEndpoint(eCapture, eConsole)
                .ok()
                .and_then(|d| {
                    d.GetId().ok().map(|pw| {
                        let s = pw.to_string().unwrap_or_default();
                        CoTaskMemFree(Some(pw.0 as *const _));
                        s
                    })
                })
                .unwrap_or_default();

            let Ok(collection) = enumerator.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)
            else {
                return Vec::new();
            };
            let count = collection.GetCount().unwrap_or(0);
            let mut out = Vec::with_capacity(count as usize);

            for i in 0..count {
                let Ok(dev) = collection.Item(i) else {
                    continue;
                };
                let Ok(pw) = dev.GetId() else {
                    continue;
                };
                let endpoint_id = pw.to_string().unwrap_or_default();
                CoTaskMemFree(Some(pw.0 as *const _));
                let guid = extract_guid(&endpoint_id);
                let name = device_name(&dev);
                let is_default = !default_id.is_empty()
                    && endpoint_id.eq_ignore_ascii_case(&default_id);
                let apo_installed = read_fx_has_our_apo(&guid);
                out.push(CaptureDeviceInfo {
                    guid,
                    endpoint_id,
                    name,
                    is_default,
                    apo_installed,
                });
            }

            out.sort_by(|a, b| b.is_default.cmp(&a.is_default).then(a.name.cmp(&b.name)));
            out
        }
    }

    pub fn is_com_apo_registered() -> bool {
        let clsid_key = format!(r"SOFTWARE\Classes\CLSID\{CLSID_FREE_SOUNDPAD_APO_STR}\InprocServer32");
        let apo_key = format!(
            r"SOFTWARE\Classes\AudioEngine\AudioProcessingObjects\{CLSID_FREE_SOUNDPAD_APO_STR}"
        );
        reg_key_exists(&clsid_key)
            && reg_key_exists(&apo_key)
            && Path::new(APO_INSTALL_DLL_PATH).exists()
    }

    pub fn is_protected_audiodg_disabled() -> bool {
        let wide_sub = to_wide(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Audio");
        let wide_val = to_wide("DisableProtectedAudioDG");
        unsafe {
            let mut hkey = HKEY::default();
            if RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(wide_sub.as_ptr()),
                None,
                KEY_READ,
                &mut hkey,
            ) != WIN32_ERROR(0)
            {
                return false;
            }
            let mut val = 0u32;
            let mut sz = std::mem::size_of::<u32>() as u32;
            let ok = RegQueryValueExW(
                hkey,
                PCWSTR(wide_val.as_ptr()),
                None,
                None,
                Some(&mut val as *mut u32 as *mut u8),
                Some(&mut sz),
            ) == WIN32_ERROR(0)
                && val == 1;
            let _ = RegCloseKey(hkey);
            ok
        }
    }

    fn reg_key_exists(subkey: &str) -> bool {
        let wide = to_wide(subkey);
        unsafe {
            let mut hkey = HKEY::default();
            if RegOpenKeyExW(HKEY_LOCAL_MACHINE, PCWSTR(wide.as_ptr()), None, KEY_READ, &mut hkey)
                == WIN32_ERROR(0)
            {
                let _ = RegCloseKey(hkey);
                true
            } else {
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new_heap_ring() -> Box<SharedAudioBuffer> {
        let mut buf = Box::new(SharedAudioBuffer {
            header: SharedAudioHeader {
                magic: 0,
                sample_rate: 0,
                channels: 0,
                capacity_samples: 0,
                write_pos: AtomicU64::new(0),
                read_pos: AtomicU64::new(0),
                gain_bits: AtomicU32::new(0),
                active: AtomicU32::new(0),
                mute_mic_while_playing: AtomicU32::new(0),
                clear_requested: AtomicU32::new(0),
                apo_mic_rate: AtomicU32::new(0),
                apo_mic_channels: AtomicU32::new(0),
                apo_heartbeat: AtomicU64::new(0),
            },
            samples: [0.0; RING_CAPACITY_SAMPLES],
        });
        buf.init(48_000, 2);
        buf
    }

    #[test]
    fn mixes_clamps_silent_and_mute_modes() {
        let mut buf = new_heap_ring();
        buf.set_gain(1.0);
        buf.set_active(true);

        // Normal sum + clamp
        let tone = [0.6f32, -0.6, 0.9, -0.9];
        assert_eq!(buf.write(&tone), 4);
        let mut mic = [0.2f32, 0.0, 0.5, -0.5];
        assert!(buf.mix_into(&mut mic, 2, 2, false));
        assert!((mic[0] - 0.8).abs() < 1e-6);
        assert!((mic[1] + 0.6).abs() < 1e-6);
        assert!(mic[2] > 0.95 && mic[2] <= 0.99);
        assert!(mic[3] < -0.95 && mic[3] >= -0.99);

        // Stereo-to-mono downmix averages L and R instead of dropping R
        assert_eq!(buf.write(&[0.2f32, 0.6]), 2);
        let mut mono = [0.0f32; 1];
        assert!(buf.mix_into(&mut mono, 1, 1, false));
        assert!((mono[0] - 0.4).abs() < 1e-6);

        // BUFFER_SILENT with pending audio flips true and fills remainder with 0.0
        assert_eq!(buf.write(&[0.3f32, -0.3]), 2);
        let mut silent = [9.0f32; 4];
        assert!(buf.mix_into(&mut silent, 2, 2, true));
        assert!((silent[0] - 0.3).abs() < 1e-6);
        assert!((silent[1] + 0.3).abs() < 1e-6);
        assert_eq!(silent[2], 0.0);
        assert_eq!(silent[3], 0.0);

        // Mute mic while playing replaces mic instead of summing
        buf.set_mute_mic_while_playing(true);
        assert_eq!(buf.write(&[0.25f32, 0.25]), 2);
        let mut loud_mic = [0.7f32, -0.7];
        assert!(buf.mix_into(&mut loud_mic, 1, 2, false));
        assert!((loud_mic[0] - 0.25).abs() < 1e-6);
        assert!((loud_mic[1] - 0.25).abs() < 1e-6);

        // request_clear drops pending audio cleanly
        assert_eq!(buf.write(&[0.5f32, 0.5]), 2);
        buf.request_clear();
        let mut unchanged = [0.1f32, 0.1];
        assert!(!buf.mix_into(&mut unchanged, 1, 2, false));
        assert!((unchanged[0] - 0.1).abs() < 1e-6);
    }

    #[cfg(windows)]
    #[test]
    fn file_backed_mapping_coherence() {
        let path = std::env::temp_dir().join(format!(
            "freesoundpad_ring_test_{}.shm",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);

        let mut producer = win::SharedRingFile::open_or_create(&path, 48_000, 2).unwrap();
        let consumer = win::SharedRingFile::open_existing(&path).unwrap();

        producer.buffer_mut().set_active(true);
        producer.buffer_mut().set_gain(1.0);
        let written = producer.buffer_mut().write(&[0.4f32, -0.4, 0.2, -0.2]);
        assert_eq!(written, 4);

        let mut mic = [0.1f32, 0.1, 0.0, 0.0];
        assert!(consumer.buffer().mix_into(&mut mic, 2, 2, false));
        consumer.buffer().bump_heartbeat();
        consumer.buffer().record_apo_format(48_000, 2);

        assert!((mic[0] - 0.5).abs() < 1e-6);
        assert!((mic[1] + 0.3).abs() < 1e-6);
        assert_eq!(producer.buffer().apo_heartbeat(), 1);
        assert_eq!(producer.buffer().apo_mic_rate(), 48_000);
        assert_eq!(producer.buffer().apo_mic_channels(), 2);

        drop(consumer);
        drop(producer);
        let _ = std::fs::remove_file(&path);
    }
}
