//! Pure-Rust Windows User-Mode Audio Processing Object (APO) DLL.
//!
//! Loaded inside `audiodg.exe` to mix soundboard audio directly into the
//! existing microphone capture stream (no virtual audio cable needed).

#![allow(non_snake_case)]

#[cfg(windows)]
mod win_apo {
    use shared_ring::win::SharedRingFile;
    use shared_ring::{CLSID_FREE_SOUNDPAD_APO_U128, SHARED_RING_FILE_PATH};
    use std::cell::UnsafeCell;
    use std::ffi::c_void;
    use std::path::PathBuf;
    use std::ptr::null_mut;
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
    use windows_core::{
        implement, BOOL, Error, IUnknown, IUnknownImpl, IUnknown_Vtbl, Interface, Ref, Result,
        GUID, HRESULT,
    };
    use windows::Win32::Foundation::{
        CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_INVALIDARG, E_NOINTERFACE,
        E_OUTOFMEMORY, E_POINTER, S_FALSE, S_OK, TRUE,
    };
    use windows::Win32::Media::Audio::Apo::{
        APOERR_FORMAT_NOT_SUPPORTED, APOERR_INVALID_APO_CLSID, APOERR_NUM_CONNECTIONS_INVALID,
        APOInitBaseStruct, APO_CONNECTION_DESCRIPTOR, APO_CONNECTION_PROPERTY, APO_FLAG,
        APO_FLAG_DEFAULT, APO_FLAG_INPLACE, APO_REG_PROPERTIES, BUFFER_SILENT, BUFFER_VALID,
        IAudioMediaType, IAudioProcessingObject, IAudioProcessingObjectConfiguration,
        IAudioProcessingObjectConfiguration_Impl, IAudioProcessingObjectConfiguration_Vtbl,
        IAudioProcessingObjectRT, IAudioProcessingObjectRT_Impl, IAudioProcessingObjectRT_Vtbl,
        IAudioProcessingObject_Impl, IAudioProcessingObject_Vtbl, IAudioSystemEffects,
        IAudioSystemEffects2, IAudioSystemEffects2_Impl, IAudioSystemEffects2_Vtbl,
        IAudioSystemEffects_Impl, IAudioSystemEffects_Vtbl, UNCOMPRESSEDAUDIOFORMAT,
    };
    use windows::Win32::System::Com::{
        CoTaskMemAlloc, IClassFactory, IClassFactory_Impl,
    };
    use windows::Win32::System::LibraryLoader::DisableThreadLibraryCalls;

    pub const CLSID_FREE_SOUNDPAD_APO: GUID = GUID::from_u128(CLSID_FREE_SOUNDPAD_APO_U128);

    /// `KSDATAFORMAT_SUBTYPE_IEEE_FLOAT` (`{00000003-0000-0010-8000-00AA00389B71}`).
    pub const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: GUID =
        GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

    const DLL_PROCESS_ATTACH: u32 = 1;
    const REOPEN_RETRY_INTERVAL: u32 = 200;

    static DLL_REF_COUNT: AtomicU32 = AtomicU32::new(0);

    /// Non-RT diagnostic breadcrumb (never called inside `APOProcess`).
    fn trace_non_rt(msg: &str) {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(r"C:\ProgramData\FreeSoundpad\apo_trace.log")
        {
            let _ = writeln!(f, "[pid={}] {msg}", std::process::id());
        }
    }

    fn copy_wide_fixed<const N: usize>(dst: &mut [u16; N], s: &str) {
        dst.fill(0);
        for (i, ch) in s.encode_utf16().take(N - 1).enumerate() {
            dst[i] = ch;
        }
    }

    fn validate_float32_format(
        opposite: &Option<IAudioMediaType>,
        requested: &IAudioMediaType,
    ) -> Result<IAudioMediaType> {
        unsafe {
            let mut req_ufmt = UNCOMPRESSEDAUDIOFORMAT::default();
            requested.GetUncompressedAudioFormat(&mut req_ufmt)?;

            let valid_float32 = req_ufmt.guidFormatType == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
                && req_ufmt.dwBytesPerSampleContainer == 4
                && req_ufmt.dwValidBitsPerSample == 32
                && req_ufmt.dwSamplesPerFrame >= 1
                && req_ufmt.fFramesPerSecond >= 8000.0;

            if !valid_float32 {
                trace_non_rt(&format!(
                    "reject format: bytes={} bits={} ch={} rate={}",
                    req_ufmt.dwBytesPerSampleContainer,
                    req_ufmt.dwValidBitsPerSample,
                    req_ufmt.dwSamplesPerFrame,
                    req_ufmt.fFramesPerSecond
                ));
                return Err(Error::from_hresult(APOERR_FORMAT_NOT_SUPPORTED));
            }

            if let Some(opp) = opposite.as_ref() {
                let mut opp_ufmt = UNCOMPRESSEDAUDIOFORMAT::default();
                opp.GetUncompressedAudioFormat(&mut opp_ufmt)?;
                let matches = opp_ufmt.guidFormatType == req_ufmt.guidFormatType
                    && opp_ufmt.dwBytesPerSampleContainer == req_ufmt.dwBytesPerSampleContainer
                    && opp_ufmt.dwValidBitsPerSample == req_ufmt.dwValidBitsPerSample
                    && opp_ufmt.dwSamplesPerFrame == req_ufmt.dwSamplesPerFrame
                    && (opp_ufmt.fFramesPerSecond - req_ufmt.fFramesPerSecond).abs() < 1.0;
                if !matches {
                    return Err(Error::from_hresult(APOERR_FORMAT_NOT_SUPPORTED));
                }
            }

            Ok(requested.clone())
        }
    }

    pub struct FreeSoundpadApo {
        initialized: AtomicBool,
        locked: AtomicBool,
        channels: AtomicU32,
        sample_rate: AtomicU32,
        ring_path: PathBuf,
        ring: UnsafeCell<Option<SharedRingFile>>,
        reopen_countdown: AtomicU32,
        cursor_pos: AtomicU64,
        seen_clear_epoch: AtomicU32,
    }

    unsafe impl Send for FreeSoundpadApo {}
    unsafe impl Sync for FreeSoundpadApo {}

    /// COM-aggregatable wrapper for `FreeSoundpadApo`.
    ///
    /// `audiodg.exe` instantiates System Effects APOs with COM aggregation
    /// (`pUnkOuter != NULL`). Slot 0 is the non-delegating `IUnknown` returned
    /// to the outer object; slots 1..5 are the delegating APO interfaces whose
    /// `QueryInterface`/`AddRef`/`Release` forward to `outer` when aggregated.
    #[repr(C)]
    pub struct AggApo {
        nondelegating_vtbl: *const IUnknown_Vtbl,
        apo_vtbl: *const IAudioProcessingObject_Vtbl,
        cfg_vtbl: *const IAudioProcessingObjectConfiguration_Vtbl,
        rt_vtbl: *const IAudioProcessingObjectRT_Vtbl,
        sfx_vtbl: *const IAudioSystemEffects_Vtbl,
        sfx2_vtbl: *const IAudioSystemEffects2_Vtbl,
        /// Weak raw pointer to controlling outer `IUnknown` (never AddRef'd).
        outer: *mut c_void,
        ref_count: AtomicU32,
        inner: FreeSoundpadApo,
    }

    unsafe impl Send for AggApo {}
    unsafe impl Sync for AggApo {}

    impl AggApo {
        const NONDELEGATING_VTBL: IUnknown_Vtbl = IUnknown_Vtbl {
            QueryInterface: Self::nd_qi,
            AddRef: Self::nd_addref,
            Release: Self::nd_release,
        };
        const APO_VTBL: IAudioProcessingObject_Vtbl =
            IAudioProcessingObject_Vtbl::new::<Self, -1>();
        const CFG_VTBL: IAudioProcessingObjectConfiguration_Vtbl =
            IAudioProcessingObjectConfiguration_Vtbl::new::<Self, -2>();
        const RT_VTBL: IAudioProcessingObjectRT_Vtbl =
            IAudioProcessingObjectRT_Vtbl::new::<Self, -3>();
        const SFX_VTBL: IAudioSystemEffects_Vtbl = IAudioSystemEffects_Vtbl::new::<Self, -4>();
        const SFX2_VTBL: IAudioSystemEffects2_Vtbl = IAudioSystemEffects2_Vtbl::new::<Self, -5>();

        pub fn new_raw(inner: FreeSoundpadApo, outer: *mut c_void) -> *mut Self {
            Box::into_raw(Box::new(Self {
                nondelegating_vtbl: &Self::NONDELEGATING_VTBL,
                apo_vtbl: &Self::APO_VTBL,
                cfg_vtbl: &Self::CFG_VTBL,
                rt_vtbl: &Self::RT_VTBL,
                sfx_vtbl: &Self::SFX_VTBL,
                sfx2_vtbl: &Self::SFX2_VTBL,
                outer,
                ref_count: AtomicU32::new(1),
                inner,
            }))
        }

        #[inline]
        unsafe fn addref_controlling(&self) {
            if !self.outer.is_null() {
                let vtbl = *(self.outer as *const *const IUnknown_Vtbl);
                ((*vtbl).AddRef)(self.outer);
            } else {
                self.ref_count.fetch_add(1, Ordering::Relaxed);
            }
        }

        unsafe fn nondelegating_qi(
            &self,
            iid: *const GUID,
            interface: *mut *mut c_void,
        ) -> HRESULT {
            if iid.is_null() || interface.is_null() {
                return E_POINTER;
            }
            let base = self as *const Self as *mut *const c_void;
            let guid = *iid;
            if guid == IUnknown::IID {
                *interface = base as *mut c_void;
                self.ref_count.fetch_add(1, Ordering::Relaxed);
                return S_OK;
            }
            let slot: Option<isize> = if guid == IAudioProcessingObject::IID {
                Some(1)
            } else if guid == IAudioProcessingObjectConfiguration::IID {
                Some(2)
            } else if guid == IAudioProcessingObjectRT::IID {
                Some(3)
            } else if guid == IAudioSystemEffects::IID {
                Some(4)
            } else if guid == IAudioSystemEffects2::IID {
                Some(5)
            } else {
                None
            };
            if let Some(idx) = slot {
                *interface = base.offset(idx) as *mut c_void;
                self.addref_controlling();
                S_OK
            } else {
                *interface = null_mut();
                E_NOINTERFACE
            }
        }

        unsafe extern "system" fn nd_qi(
            this: *mut c_void,
            iid: *const GUID,
            interface: *mut *mut c_void,
        ) -> HRESULT {
            let me = &*(this as *const Self);
            me.nondelegating_qi(iid, interface)
        }

        unsafe extern "system" fn nd_addref(this: *mut c_void) -> u32 {
            let me = &*(this as *const Self);
            me.ref_count.fetch_add(1, Ordering::Relaxed) + 1
        }

        unsafe extern "system" fn nd_release(this: *mut c_void) -> u32 {
            let ptr = this as *mut Self;
            let remaining = (*ptr).ref_count.fetch_sub(1, Ordering::Release) - 1;
            if remaining == 0 {
                std::sync::atomic::fence(Ordering::Acquire);
                drop(Box::from_raw(ptr));
            }
            remaining
        }
    }

    impl windows_core::ComObjectInner for FreeSoundpadApo {
        type Outer = AggApo;
        fn into_object(self) -> windows_core::ComObject<Self> {
            unreachable!("FreeSoundpadApo is constructed via AggApo::new_raw")
        }
    }

    impl IUnknownImpl for AggApo {
        type Impl = FreeSoundpadApo;

        fn get_impl(&self) -> &Self::Impl {
            &self.inner
        }

        fn get_impl_mut(&mut self) -> &mut Self::Impl {
            &mut self.inner
        }

        fn into_inner(self) -> Self::Impl {
            self.inner
        }

        unsafe fn QueryInterface(&self, iid: *const GUID, interface: *mut *mut c_void) -> HRESULT {
            if !self.outer.is_null() {
                let vtbl = *(self.outer as *const *const IUnknown_Vtbl);
                ((*vtbl).QueryInterface)(self.outer, iid, interface)
            } else {
                self.nondelegating_qi(iid, interface)
            }
        }

        fn AddRef(&self) -> u32 {
            if !self.outer.is_null() {
                unsafe {
                    let vtbl = *(self.outer as *const *const IUnknown_Vtbl);
                    ((*vtbl).AddRef)(self.outer)
                }
            } else {
                self.ref_count.fetch_add(1, Ordering::Relaxed) + 1
            }
        }

        unsafe fn Release(self_: *mut Self) -> u32 {
            let outer = (*self_).outer;
            if !outer.is_null() {
                let vtbl = *(outer as *const *const IUnknown_Vtbl);
                ((*vtbl).Release)(outer)
            } else {
                Self::nd_release(self_ as *mut c_void)
            }
        }

        fn is_reference_count_one(&self) -> bool {
            self.ref_count.load(Ordering::Acquire) == 1
        }

        unsafe fn GetTrustLevel(&self, value: *mut i32) -> HRESULT {
            if !value.is_null() {
                *value = 0;
            }
            S_OK
        }

        fn to_object(&self) -> windows_core::ComObject<Self::Impl>
        where
            Self::Impl: windows_core::ComObjectInner<Outer = Self>,
        {
            unreachable!("AggApo is managed via COM aggregation")
        }
    }

    impl FreeSoundpadApo {
        pub fn new() -> Self {
            Self::with_ring_path(PathBuf::from(SHARED_RING_FILE_PATH))
        }

        pub fn with_ring_path(ring_path: PathBuf) -> Self {
            DLL_REF_COUNT.fetch_add(1, Ordering::AcqRel);
            Self {
                initialized: AtomicBool::new(false),
                locked: AtomicBool::new(false),
                channels: AtomicU32::new(1),
                sample_rate: AtomicU32::new(48_000),
                ring_path,
                ring: UnsafeCell::new(None),
                reopen_countdown: AtomicU32::new(0),
                cursor_pos: AtomicU64::new(u64::MAX),
                seen_clear_epoch: AtomicU32::new(0),
            }
        }
    }

    impl Drop for FreeSoundpadApo {
        fn drop(&mut self) {
            DLL_REF_COUNT.fetch_sub(1, Ordering::AcqRel);
        }
    }

    impl IAudioProcessingObject_Impl for AggApo {
        fn Reset(&self) -> Result<()> {
            Ok(())
        }

        fn GetLatency(&self) -> Result<i64> {
            Ok(0)
        }

        fn GetRegistrationProperties(&self) -> Result<*mut APO_REG_PROPERTIES> {
            trace_non_rt("GetRegistrationProperties");
            unsafe {
                let raw = CoTaskMemAlloc(std::mem::size_of::<APO_REG_PROPERTIES>())
                    as *mut APO_REG_PROPERTIES;
                if raw.is_null() {
                    return Err(Error::from_hresult(E_OUTOFMEMORY));
                }
                raw.write(APO_REG_PROPERTIES::default());
                let props = &mut *raw;
                props.clsid = CLSID_FREE_SOUNDPAD_APO;
                props.Flags = APO_FLAG(APO_FLAG_INPLACE.0 | APO_FLAG_DEFAULT.0);
                copy_wide_fixed(&mut props.szFriendlyName, "FreeSoundpad Mic Injector APO");
                copy_wide_fixed(&mut props.szCopyrightInfo, "MIT Open Source");
                props.u32MajorVersion = 1;
                props.u32MinorVersion = 0;
                props.u32MinInputConnections = 1;
                props.u32MaxInputConnections = 1;
                props.u32MinOutputConnections = 1;
                props.u32MaxOutputConnections = 1;
                props.u32MaxInstances = u32::MAX;
                props.u32NumAPOInterfaces = 1;
                props.iidAPOInterfaceList[0] = IAudioProcessingObject::IID;
                Ok(raw)
            }
        }

        fn Initialize(&self, cbdatasize: u32, pbydata: *const u8) -> Result<()> {
            trace_non_rt(&format!("Initialize cbdatasize={cbdatasize}"));
            if pbydata.is_null() || (cbdatasize as usize) < std::mem::size_of::<APOInitBaseStruct>()
            {
                return Err(Error::from_hresult(E_INVALIDARG));
            }
            unsafe {
                let init = (pbydata as *const APOInitBaseStruct).read_unaligned();
                if init.clsid != CLSID_FREE_SOUNDPAD_APO {
                    return Err(Error::from_hresult(APOERR_INVALID_APO_CLSID));
                }
            }
            self.inner.initialized.store(true, Ordering::Release);
            Ok(())
        }

        fn IsInputFormatSupported(
            &self,
            poppositeformat: Ref<IAudioMediaType>,
            prequestedinputformat: Ref<IAudioMediaType>,
        ) -> Result<IAudioMediaType> {
            let req = prequestedinputformat.ok()?;
            let opp = poppositeformat.as_ref().cloned();
            validate_float32_format(&opp, req)
        }

        fn IsOutputFormatSupported(
            &self,
            poppositeformat: Ref<IAudioMediaType>,
            prequestedoutputformat: Ref<IAudioMediaType>,
        ) -> Result<IAudioMediaType> {
            let req = prequestedoutputformat.ok()?;
            let opp = poppositeformat.as_ref().cloned();
            validate_float32_format(&opp, req)
        }

        fn GetInputChannelCount(&self) -> Result<u32> {
            Ok(self.inner.channels.load(Ordering::Relaxed).max(1))
        }
    }

    impl IAudioProcessingObjectConfiguration_Impl for AggApo {
        fn LockForProcess(
            &self,
            u32numinputconnections: u32,
            ppinputconnections: *const *const APO_CONNECTION_DESCRIPTOR,
            u32numoutputconnections: u32,
            ppoutputconnections: *const *const APO_CONNECTION_DESCRIPTOR,
        ) -> Result<()> {
            if u32numinputconnections != 1 || u32numoutputconnections != 1 {
                return Err(Error::from_hresult(APOERR_NUM_CONNECTIONS_INVALID));
            }
            if ppinputconnections.is_null() || ppoutputconnections.is_null() {
                return Err(Error::from_hresult(E_POINTER));
            }

            unsafe {
                let in_desc_ptr = *ppinputconnections;
                if in_desc_ptr.is_null() {
                    return Err(Error::from_hresult(E_POINTER));
                }
                let in_desc = &*in_desc_ptr;
                if let Some(fmt) = in_desc.pFormat.as_ref() {
                    let wfx = fmt.GetAudioFormat();
                    if !wfx.is_null() {
                        let wfx_val = wfx.read_unaligned();
                        self.inner
                            .channels
                            .store((wfx_val.nChannels as u32).max(1), Ordering::Release);
                        self.inner
                            .sample_rate
                            .store(wfx_val.nSamplesPerSec.max(8_000), Ordering::Release);
                    }
                }

                let ring_slot = &mut *self.inner.ring.get();
                *ring_slot = SharedRingFile::open_existing(&self.inner.ring_path).ok();
                trace_non_rt(&format!(
                    "LockForProcess rate={} ch={} ring_ok={}",
                    self.inner.sample_rate.load(Ordering::Relaxed),
                    self.inner.channels.load(Ordering::Relaxed),
                    ring_slot.is_some()
                ));
                if let Some(ring) = ring_slot.as_ref() {
                    ring.buffer().record_apo_format(
                        self.inner.sample_rate.load(Ordering::Relaxed),
                        self.inner.channels.load(Ordering::Relaxed),
                    );
                    // Attach cursor to current live write head (unless test pre-filled from 0).
                    let cur = self.inner.cursor_pos.load(Ordering::Relaxed);
                    if cur == u64::MAX {
                        let w = ring.buffer().header.write_pos.load(Ordering::Acquire);
                        let ep = ring.buffer().header.clear_requested.load(Ordering::Acquire);
                        self.inner.cursor_pos.store(w, Ordering::Relaxed);
                        self.inner.seen_clear_epoch.store(ep, Ordering::Relaxed);
                    }
                }
            }

            self.inner.reopen_countdown.store(0, Ordering::Release);
            self.inner.locked.store(true, Ordering::Release);
            Ok(())
        }

        fn UnlockForProcess(&self) -> Result<()> {
            self.inner.locked.store(false, Ordering::Release);
            Ok(())
        }
    }

    impl IAudioProcessingObjectRT_Impl for AggApo {
        /// REAL-TIME AUDIO THREAD inside `audiodg.exe`.
        /// Rules: NO heap allocation, NO mutex locks, NO blocking I/O.
        fn APOProcess(
            &self,
            _u32numinputconnections: u32,
            ppinputconnections: *const *const APO_CONNECTION_PROPERTY,
            _u32numoutputconnections: u32,
            ppoutputconnections: *mut *mut APO_CONNECTION_PROPERTY,
        ) {
            unsafe {
                if ppinputconnections.is_null() || ppoutputconnections.is_null() {
                    return;
                }
                let in_conn_ptr = *ppinputconnections;
                let out_conn_ptr = *ppoutputconnections;
                if in_conn_ptr.is_null() || out_conn_ptr.is_null() {
                    return;
                }

                let in_conn = &*in_conn_ptr;
                let out_conn = &mut *out_conn_ptr;
                let frames = in_conn.u32ValidFrameCount as usize;
                let channels = self.inner.channels.load(Ordering::Relaxed).max(1) as usize;
                let total = frames * channels;

                let ring_slot = &mut *self.inner.ring.get();
                if ring_slot.is_none() {
                    let cd = self.inner.reopen_countdown.load(Ordering::Relaxed);
                    if cd == 0 {
                        // ponytail: retry open_existing every 200 RT callbacks (~2s) until ring.shm exists.
                        self.inner
                            .reopen_countdown
                            .store(REOPEN_RETRY_INTERVAL, Ordering::Relaxed);
                        *ring_slot = SharedRingFile::open_existing(&self.inner.ring_path).ok();
                        if let Some(ring) = ring_slot.as_ref() {
                            ring.buffer().record_apo_format(
                                self.inner.sample_rate.load(Ordering::Relaxed),
                                channels as u32,
                            );
                        }
                    } else {
                        self.inner.reopen_countdown.store(cd - 1, Ordering::Relaxed);
                    }
                }

                let mut out_flags = in_conn.u32BufferFlags;

                if let Some(ring) = ring_slot.as_ref() {
                    ring.buffer().bump_heartbeat();

                    if total > 0 && in_conn.pBuffer != 0 && out_conn.pBuffer != 0 {
                        let in_ptr = in_conn.pBuffer as *const f32;
                        let out_ptr = out_conn.pBuffer as *mut f32;

                        if in_conn.u32BufferFlags == BUFFER_VALID {
                            if out_ptr as *const f32 != in_ptr {
                                std::ptr::copy_nonoverlapping(in_ptr, out_ptr, total);
                            }
                            let out_slice = std::slice::from_raw_parts_mut(out_ptr, total);
                            ring.buffer().mix_into_cursor(
                                out_slice,
                                frames,
                                channels,
                                false,
                                &self.inner.cursor_pos,
                                &self.inner.seen_clear_epoch,
                            );
                            out_flags = BUFFER_VALID;
                        } else if in_conn.u32BufferFlags == BUFFER_SILENT {
                            let out_slice = std::slice::from_raw_parts_mut(out_ptr, total);
                            if ring.buffer().mix_into_cursor(
                                out_slice,
                                frames,
                                channels,
                                true,
                                &self.inner.cursor_pos,
                                &self.inner.seen_clear_epoch,
                            ) {
                                out_flags = BUFFER_VALID;
                            } else {
                                out_flags = BUFFER_SILENT;
                            }
                        }
                    }
                } else if in_conn.u32BufferFlags == BUFFER_VALID
                    && total > 0
                    && in_conn.pBuffer != 0
                    && out_conn.pBuffer != 0
                {
                    let in_ptr = in_conn.pBuffer as *const f32;
                    let out_ptr = out_conn.pBuffer as *mut f32;
                    if out_ptr as *const f32 != in_ptr {
                        std::ptr::copy_nonoverlapping(in_ptr, out_ptr, total);
                    }
                }

                out_conn.u32ValidFrameCount = in_conn.u32ValidFrameCount;
                out_conn.u32BufferFlags = out_flags;
            }
        }

        fn CalcInputFrames(&self, u32outputframecount: u32) -> u32 {
            u32outputframecount
        }

        fn CalcOutputFrames(&self, u32inputframecount: u32) -> u32 {
            u32inputframecount
        }
    }

    impl IAudioSystemEffects_Impl for AggApo {}

    impl IAudioSystemEffects2_Impl for AggApo {
        fn GetEffectsList(
            &self,
            ppeffectsids: *mut *mut GUID,
            pceffects: *mut u32,
            _event: windows::Win32::Foundation::HANDLE,
        ) -> Result<()> {
            unsafe {
                if !ppeffectsids.is_null() {
                    *ppeffectsids = null_mut();
                }
                if !pceffects.is_null() {
                    *pceffects = 0;
                }
            }
            Ok(())
        }
    }

    #[implement(IClassFactory)]
    struct FreeSoundpadClassFactory;

    impl IClassFactory_Impl for FreeSoundpadClassFactory_Impl {
        fn CreateInstance(
            &self,
            punkouter: Ref<IUnknown>,
            riid: *const GUID,
            ppvobject: *mut *mut c_void,
        ) -> Result<()> {
            if riid.is_null() || ppvobject.is_null() {
                return Err(Error::from_hresult(E_POINTER));
            }
            let outer_raw = punkouter.as_ref().map(|u| u.as_raw()).unwrap_or(null_mut());
            let agg = !outer_raw.is_null();
            let req_iid = unsafe { *riid };
            if agg && req_iid != IUnknown::IID {
                trace_non_rt(&format!("CreateInstance agg=true non-IUnknown riid={req_iid:?}"));
                return Err(Error::from_hresult(CLASS_E_NOAGGREGATION));
            }
            let raw = AggApo::new_raw(FreeSoundpadApo::new(), outer_raw);
            let hr = unsafe {
                if agg {
                    // Return non-delegating IUnknown with initial ref_count = 1.
                    *ppvobject = raw as *mut c_void;
                    S_OK
                } else {
                    let res = (*raw).nondelegating_qi(riid, ppvobject);
                    // Drop the initial creation ref so only the QI ref remains (or frees on error).
                    AggApo::nd_release(raw as *mut c_void);
                    res
                }
            };
            trace_non_rt(&format!(
                "CreateInstance agg={agg} riid={req_iid:?} hr=0x{:08X}",
                hr.0 as u32
            ));
            hr.ok()
        }

        fn LockServer(&self, flock: BOOL) -> Result<()> {
            if flock.as_bool() {
                DLL_REF_COUNT.fetch_add(1, Ordering::AcqRel);
            } else {
                DLL_REF_COUNT.fetch_sub(1, Ordering::AcqRel);
            }
            Ok(())
        }
    }

    #[no_mangle]
    pub unsafe extern "system" fn DllMain(
        hinst: windows::Win32::Foundation::HMODULE,
        reason: u32,
        _reserved: *mut c_void,
    ) -> BOOL {
        if reason == DLL_PROCESS_ATTACH {
            let _ = DisableThreadLibraryCalls(hinst);
        }
        TRUE
    }

    #[no_mangle]
    pub unsafe extern "system" fn DllGetClassObject(
        rclsid: *const GUID,
        riid: *const GUID,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if rclsid.is_null() || riid.is_null() || ppv.is_null() {
            return E_POINTER;
        }
        *ppv = null_mut();
        if *rclsid != CLSID_FREE_SOUNDPAD_APO {
            return CLASS_E_CLASSNOTAVAILABLE;
        }
        trace_non_rt("DllGetClassObject");
        let factory: IClassFactory = FreeSoundpadClassFactory.into();
        factory.query(riid, ppv)
    }

    #[no_mangle]
    pub extern "system" fn DllCanUnloadNow() -> HRESULT {
        if DLL_REF_COUNT.load(Ordering::Acquire) == 0 {
            S_OK
        } else {
            S_FALSE
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::mem::ManuallyDrop;
        use windows::Win32::Media::Audio::Apo::{
            IAudioMediaType_Impl, APO_CONNECTION_BUFFER_TYPE_EXTERNAL,
        };
        use windows::Win32::Media::Audio::WAVEFORMATEX;
        use windows::Win32::System::Com::CoTaskMemFree;

        #[implement(IAudioMediaType)]
        struct MockFloatMediaType {
            wfx: WAVEFORMATEX,
        }

        impl MockFloatMediaType {
            fn new(sample_rate: u32, channels: u16) -> Self {
                Self {
                    wfx: WAVEFORMATEX {
                        wFormatTag: 3, // WAVE_FORMAT_IEEE_FLOAT
                        nChannels: channels,
                        nSamplesPerSec: sample_rate,
                        nAvgBytesPerSec: sample_rate * channels as u32 * 4,
                        nBlockAlign: channels * 4,
                        wBitsPerSample: 32,
                        cbSize: 0,
                    },
                }
            }
        }

        impl IAudioMediaType_Impl for MockFloatMediaType_Impl {
            fn IsCompressedFormat(&self) -> Result<BOOL> {
                Ok(false.into())
            }
            fn IsEqual(&self, _other: Ref<IAudioMediaType>) -> Result<u32> {
                Ok(0)
            }
            fn GetAudioFormat(&self) -> *mut WAVEFORMATEX {
                &self.wfx as *const WAVEFORMATEX as *mut WAVEFORMATEX
            }
            fn GetUncompressedAudioFormat(&self, out: *mut UNCOMPRESSEDAUDIOFORMAT) -> Result<()> {
                unsafe {
                    *out = UNCOMPRESSEDAUDIOFORMAT {
                        guidFormatType: KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
                        dwSamplesPerFrame: self.wfx.nChannels as u32,
                        dwBytesPerSampleContainer: 4,
                        dwValidBitsPerSample: 32,
                        fFramesPerSecond: self.wfx.nSamplesPerSec as f32,
                        dwChannelMask: 0,
                    };
                }
                Ok(())
            }
        }

        #[test]
        fn com_lifecycle_valid_and_silent() {
            unsafe {
                // 1) Test DllGetClassObject -> IClassFactory -> CreateInstance
                let mut factory_ptr: *mut c_void = null_mut();
                let hr = DllGetClassObject(
                    &CLSID_FREE_SOUNDPAD_APO,
                    &IClassFactory::IID,
                    &mut factory_ptr,
                );
                assert_eq!(hr, S_OK);
                let factory = IClassFactory::from_raw(factory_ptr);

                let apo_obj: IAudioProcessingObject = factory.CreateInstance(None).unwrap();
                let props_ptr = apo_obj.GetRegistrationProperties().unwrap();
                assert!(!props_ptr.is_null());
                assert_eq!((*props_ptr).clsid, CLSID_FREE_SOUNDPAD_APO);
                CoTaskMemFree(Some(props_ptr as *const c_void));

                let init = APOInitBaseStruct {
                    cbSize: std::mem::size_of::<APOInitBaseStruct>() as u32,
                    clsid: CLSID_FREE_SOUNDPAD_APO,
                };
                let init_bytes = std::slice::from_raw_parts(
                    &init as *const APOInitBaseStruct as *const u8,
                    std::mem::size_of::<APOInitBaseStruct>(),
                );
                apo_obj.Initialize(init_bytes).unwrap();

                let fmt: IAudioMediaType = MockFloatMediaType::new(48_000, 2).into();
                let supported = apo_obj.IsInputFormatSupported(None, &fmt).unwrap();
                let supported_rate = supported.GetAudioFormat().read_unaligned().nSamplesPerSec;
                assert_eq!(supported_rate, 48_000);

                // 2) Test real mixing through LockForProcess + APOProcess using temp ring file
                let path = std::env::temp_dir().join(format!(
                    "freesoundpad_apo_test_{}.shm",
                    std::process::id()
                ));
                let _ = std::fs::remove_file(&path);
                let mut producer = SharedRingFile::open_or_create(&path, 48_000, 2).unwrap();
                producer.buffer_mut().set_active(true);
                producer.buffer_mut().set_gain(1.0);

                let custom_raw =
                    AggApo::new_raw(FreeSoundpadApo::with_ring_path(path.clone()), null_mut());
                let mut apo_ptr: *mut c_void = null_mut();
                assert_eq!(
                    (*custom_raw).nondelegating_qi(&IAudioProcessingObject::IID, &mut apo_ptr),
                    S_OK
                );
                AggApo::nd_release(custom_raw as *mut c_void);
                let custom_apo = IAudioProcessingObject::from_raw(apo_ptr);
                let cfg: IAudioProcessingObjectConfiguration = custom_apo.cast().unwrap();
                let rt: IAudioProcessingObjectRT = custom_apo.cast().unwrap();

                let desc = APO_CONNECTION_DESCRIPTOR {
                    Type: APO_CONNECTION_BUFFER_TYPE_EXTERNAL,
                    pBuffer: 0,
                    u32MaxFrameCount: 480,
                    pFormat: ManuallyDrop::new(Some(fmt.clone())),
                    u32Signature: 0,
                };
                let in_descs = [&desc as *const APO_CONNECTION_DESCRIPTOR];
                let out_descs = [&desc as *const APO_CONNECTION_DESCRIPTOR];
                cfg.LockForProcess(&in_descs, &out_descs).unwrap();
                producer.buffer_mut().write(&[0.5f32, -0.5, 0.25, -0.25]);

                // BUFFER_VALID case
                let mut valid_buf = [0.2f32, 0.1];
                let in_prop = APO_CONNECTION_PROPERTY {
                    pBuffer: valid_buf.as_mut_ptr() as usize,
                    u32ValidFrameCount: 1,
                    u32BufferFlags: BUFFER_VALID,
                    u32Signature: 0,
                };
                let mut out_prop = in_prop;
                let in_ptrs = [&in_prop as *const APO_CONNECTION_PROPERTY];
                let mut out_ptrs = [&mut out_prop as *mut APO_CONNECTION_PROPERTY];
                rt.APOProcess(1, in_ptrs.as_ptr(), 1, out_ptrs.as_mut_ptr());
                assert!((valid_buf[0] - 0.7).abs() < 1e-6);
                assert!((valid_buf[1] + 0.4).abs() < 1e-6);
                assert_eq!(out_prop.u32BufferFlags, BUFFER_VALID);

                // BUFFER_SILENT case flips to BUFFER_VALID when clip samples are queued
                let mut silent_buf = [0.0f32, 0.0];
                let in_prop2 = APO_CONNECTION_PROPERTY {
                    pBuffer: silent_buf.as_mut_ptr() as usize,
                    u32ValidFrameCount: 1,
                    u32BufferFlags: BUFFER_SILENT,
                    u32Signature: 0,
                };
                let mut out_prop2 = in_prop2;
                let in_ptrs2 = [&in_prop2 as *const APO_CONNECTION_PROPERTY];
                let mut out_ptrs2 = [&mut out_prop2 as *mut APO_CONNECTION_PROPERTY];
                rt.APOProcess(1, in_ptrs2.as_ptr(), 1, out_ptrs2.as_mut_ptr());
                assert!((silent_buf[0] - 0.25).abs() < 1e-6);
                assert!((silent_buf[1] + 0.25).abs() < 1e-6);
                assert_eq!(out_prop2.u32BufferFlags, BUFFER_VALID);

                assert!(producer.buffer().apo_heartbeat() >= 2);
                assert_eq!(producer.buffer().apo_mic_rate(), 48_000);

                ManuallyDrop::into_inner(desc.pFormat);
                cfg.UnlockForProcess().unwrap();
                drop(rt);
                drop(cfg);
                drop(custom_apo);
                drop(producer);
                let _ = std::fs::remove_file(&path);
            }
        }

        #[test]
        fn com_aggregation_delegates_to_outer() {
            use std::sync::atomic::AtomicU32;

            #[repr(C)]
            struct MockOuter {
                vtbl: *const IUnknown_Vtbl,
                addref_calls: AtomicU32,
                release_calls: AtomicU32,
                qi_calls: AtomicU32,
            }

            unsafe extern "system" fn outer_qi(
                this: *mut c_void,
                _iid: *const GUID,
                out: *mut *mut c_void,
            ) -> HRESULT {
                let m = &*(this as *const MockOuter);
                m.qi_calls.fetch_add(1, Ordering::Relaxed);
                *out = null_mut();
                E_NOINTERFACE
            }
            unsafe extern "system" fn outer_addref(this: *mut c_void) -> u32 {
                let m = &*(this as *const MockOuter);
                m.addref_calls.fetch_add(1, Ordering::Relaxed) + 1
            }
            unsafe extern "system" fn outer_release(this: *mut c_void) -> u32 {
                let m = &*(this as *const MockOuter);
                m.release_calls.fetch_add(1, Ordering::Relaxed) + 1
            }

            const OUTER_VTBL: IUnknown_Vtbl = IUnknown_Vtbl {
                QueryInterface: outer_qi,
                AddRef: outer_addref,
                Release: outer_release,
            };

            unsafe {
                let mut outer = MockOuter {
                    vtbl: &OUTER_VTBL,
                    addref_calls: AtomicU32::new(0),
                    release_calls: AtomicU32::new(0),
                    qi_calls: AtomicU32::new(0),
                };
                let outer_unk = IUnknown::from_raw(&mut outer as *mut MockOuter as *mut c_void);

                let mut factory_ptr: *mut c_void = null_mut();
                assert_eq!(
                    DllGetClassObject(&CLSID_FREE_SOUNDPAD_APO, &IClassFactory::IID, &mut factory_ptr),
                    S_OK
                );
                let factory = IClassFactory::from_raw(factory_ptr);

                // Outer creates inner via COM aggregation (pUnkOuter != NULL, riid == IID_IUnknown).
                let inner_unk: IUnknown = factory.CreateInstance(&outer_unk).unwrap();
                assert_eq!(outer.addref_calls.load(Ordering::Relaxed), 0);

                // Querying an APO interface through inner's non-delegating IUnknown AddRefs outer.
                let apo: IAudioProcessingObject = inner_unk.cast().unwrap();
                assert_eq!(outer.addref_calls.load(Ordering::Relaxed), 1);

                // Calling Initialize on the aggregated APO works cleanly.
                let init = APOInitBaseStruct {
                    cbSize: std::mem::size_of::<APOInitBaseStruct>() as u32,
                    clsid: CLSID_FREE_SOUNDPAD_APO,
                };
                let init_bytes = std::slice::from_raw_parts(
                    &init as *const APOInitBaseStruct as *const u8,
                    std::mem::size_of::<APOInitBaseStruct>(),
                );
                apo.Initialize(init_bytes).unwrap();

                // Querying an unknown interface on the delegating APO delegates to outer.
                let mut dummy: *mut c_void = null_mut();
                let _ = apo.query(&IClassFactory::IID, &mut dummy);
                assert_eq!(outer.qi_calls.load(Ordering::Relaxed), 1);

                // Dropping the delegating APO calls outer.Release (NOT inner's Release).
                drop(apo);
                assert_eq!(outer.release_calls.load(Ordering::Relaxed), 1);

                // Dropping inner_unk frees AggApo cleanly without touching outer.
                drop(inner_unk);
                assert_eq!(outer.release_calls.load(Ordering::Relaxed), 1);

                // Avoid calling outer_release when dropping our stack-allocated outer_unk.
                std::mem::forget(outer_unk);
            }
        }
    }
}
