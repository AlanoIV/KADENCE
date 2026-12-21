//! Elevated pure-Rust installer/uninstaller for FreeSoundpad Windows Capture APO.
//!
//! Subcommands:
//!   apo_installer status
//!   apo_installer install [--device <GUID>] [--dll <path>]
//!   apo_installer uninstall [--device <GUID>]

use serde::{Deserialize, Serialize};
use shared_ring::devices::{
    enumerate_capture_devices, is_com_apo_registered, is_protected_audiodg_disabled,
    FX_COMPOSITE_SFX_VALUE, FX_SINGLE_SFX_VALUE,
};
use shared_ring::{
    APO_INSTALL_DIR, APO_INSTALL_DLL_PATH, CLSID_FREE_SOUNDPAD_APO_STR, PROGRAM_DATA_DIR,
    SHARED_RING_FILE_PATH,
};
use std::env;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::ptr::null_mut;
use std::thread;
use std::time::Duration;
use windows_core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, HANDLE, HLOCAL, LocalFree, LUID, WIN32_ERROR,
};
use windows::Win32::Security::Authorization::{
    ConvertStringSidToSidW, SetEntriesInAclW, SetNamedSecurityInfoW, EXPLICIT_ACCESS_W,
    GRANT_ACCESS, SE_REGISTRY_KEY, TRUSTEE_IS_SID, TRUSTEE_IS_UNKNOWN, TRUSTEE_W,
};
use windows::Win32::Security::{
    AdjustTokenPrivileges, GetTokenInformation, LookupPrivilegeValueW, TokenElevation, ACL,
    DACL_SECURITY_INFORMATION, LUID_AND_ATTRIBUTES, OWNER_SECURITY_INFORMATION,
    PSECURITY_DESCRIPTOR, PSID, SE_PRIVILEGE_ENABLED, TOKEN_ADJUST_PRIVILEGES,
    TOKEN_ELEVATION, TOKEN_PRIVILEGES, TOKEN_QUERY,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_ALL_ACCESS, KEY_READ, KEY_SET_VALUE,
    REG_DWORD, REG_MULTI_SZ, REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE,
};
use windows::Win32::System::Services::{
    CloseServiceHandle, ControlService, OpenSCManagerW, OpenServiceW, QueryServiceStatus,
    StartServiceW, SC_MANAGER_CONNECT, SERVICE_CONTROL_STOP, SERVICE_QUERY_STATUS,
    SERVICE_RUNNING, SERVICE_START, SERVICE_STATUS, SERVICE_STOP, SERVICE_STOPPED,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

const FX_ASSOCIATION_VALUE: &str = "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},0";
const SFX_MODES_VALUE: &str = "{d3993a3f-99c2-4402-b5ec-a92a0367664b},5";
const DISABLE_SYSFX_VALUE: &str = "{1da5d803-d492-4edd-8c23-e0c0ffee7f0e},5";
const APO_IFACE_IAPO: &str = "{FD7F2B29-24D0-4B5C-B177-592C39F9CA10}";
const MODE_GUIDS: [&str; 3] = [
    "{C18E2F7E-933D-4965-B7D1-1EEF228D2AF3}", // DEFAULT
    "{FC1CFC9B-B9D6-4CFA-B5E0-4BB2166878B2}", // SPEECH
    "{98951333-B9CD-48B1-A0A3-FF40682D73F7}", // COMMUNICATIONS
];

#[derive(Serialize, Deserialize, Default)]
struct FxBackup {
    guid: String,
    association: Option<String>,
    single_sfx: Option<String>,
    composite_sfx: Option<Vec<String>>,
    sfx_modes: Option<Vec<String>>,
    disable_sysfx: Option<u32>,
    prev_disable_protected_audiodg: Option<u32>,
}

fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

fn encode_multi_sz(items: &[String]) -> Vec<u8> {
    let mut u16s = Vec::new();
    for item in items {
        u16s.extend(item.encode_utf16());
        u16s.push(0);
    }
    u16s.push(0);
    let mut bytes = Vec::with_capacity(u16s.len() * 2);
    for w in u16s {
        bytes.extend_from_slice(&w.to_le_bytes());
    }
    bytes
}

fn encode_sz(s: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity((s.len() + 1) * 2);
    for w in s.encode_utf16().chain(std::iter::once(0)) {
        bytes.extend_from_slice(&w.to_le_bytes());
    }
    bytes
}

fn is_elevated() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elev = TOKEN_ELEVATION::default();
        let mut ret_len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elev as *mut TOKEN_ELEVATION as *mut _),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        )
        .is_ok()
            && elev.TokenIsElevated != 0;
        let _ = CloseHandle(token);
        ok
    }
}

fn enable_privilege(name: &str) -> Result<(), String> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut token,
        )
        .map_err(|e| format!("OpenProcessToken failed: {e}"))?;

        let mut luid = LUID::default();
        let wide = to_wide(name);
        if let Err(e) = LookupPrivilegeValueW(None, PCWSTR(wide.as_ptr()), &mut luid) {
            let _ = CloseHandle(token);
            return Err(format!("LookupPrivilegeValueW({name}) failed: {e}"));
        }

        let tp = TOKEN_PRIVILEGES {
            PrivilegeCount: 1,
            Privileges: [LUID_AND_ATTRIBUTES {
                Luid: luid,
                Attributes: SE_PRIVILEGE_ENABLED,
            }],
        };
        let res = AdjustTokenPrivileges(token, false, Some(&tp), 0, None, None);
        let _ = CloseHandle(token);
        res.map_err(|e| format!("AdjustTokenPrivileges({name}) failed: {e}"))
    }
}

fn take_fx_key_ownership(subkey_rel: &str) -> Result<(), String> {
    let _ = enable_privilege("SeTakeOwnershipPrivilege");
    let _ = enable_privilege("SeRestorePrivilege");
    let object_name = format!(r"MACHINE\{subkey_rel}");
    let wide_obj = to_wide(&object_name);
    let wide_admin_sid = to_wide("S-1-5-32-544"); // BUILTIN\Administrators

    unsafe {
        let mut admin_sid = PSID::default();
        ConvertStringSidToSidW(PCWSTR(wide_admin_sid.as_ptr()), &mut admin_sid)
            .map_err(|e| format!("ConvertStringSidToSidW failed: {e}"))?;

        let owner_res = SetNamedSecurityInfoW(
            PCWSTR(wide_obj.as_ptr()),
            SE_REGISTRY_KEY,
            OWNER_SECURITY_INFORMATION,
            Some(admin_sid),
            None,
            None,
            None,
        );
        if owner_res != WIN32_ERROR(0) {
            let _ = LocalFree(Some(HLOCAL(admin_sid.0)));
            return Err(format!("SetNamedSecurityInfoW(owner) failed: {}", owner_res.0));
        }

        let mut old_dacl: *mut ACL = null_mut();
        let mut sd = PSECURITY_DESCRIPTOR::default();
        let get_res = windows::Win32::Security::Authorization::GetNamedSecurityInfoW(
            PCWSTR(wide_obj.as_ptr()),
            SE_REGISTRY_KEY,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(&mut old_dacl),
            None,
            &mut sd,
        );
        if get_res != WIN32_ERROR(0) {
            let _ = LocalFree(Some(HLOCAL(admin_sid.0)));
            return Err(format!("GetNamedSecurityInfoW failed: {}", get_res.0));
        }

        let ea = EXPLICIT_ACCESS_W {
            grfAccessPermissions: KEY_ALL_ACCESS.0,
            grfAccessMode: GRANT_ACCESS,
            grfInheritance: windows::Win32::Security::ACE_FLAGS(0),
            Trustee: TRUSTEE_W {
                pMultipleTrustee: null_mut(),
                MultipleTrusteeOperation:
                    windows::Win32::Security::Authorization::NO_MULTIPLE_TRUSTEE,
                TrusteeForm: TRUSTEE_IS_SID,
                TrusteeType: TRUSTEE_IS_UNKNOWN,
                ptstrName: PWSTR(admin_sid.0 as *mut u16),
            },
        };

        let mut new_dacl: *mut ACL = null_mut();
        let acl_res = SetEntriesInAclW(Some(&[ea]), Some(old_dacl), &mut new_dacl);
        if acl_res != WIN32_ERROR(0) {
            let _ = LocalFree(Some(HLOCAL(sd.0)));
            let _ = LocalFree(Some(HLOCAL(admin_sid.0)));
            return Err(format!("SetEntriesInAclW failed: {}", acl_res.0));
        }

        let dacl_res = SetNamedSecurityInfoW(
            PCWSTR(wide_obj.as_ptr()),
            SE_REGISTRY_KEY,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(new_dacl),
            None,
        );

        let _ = LocalFree(Some(HLOCAL(new_dacl as *mut _)));
        let _ = LocalFree(Some(HLOCAL(sd.0)));
        let _ = LocalFree(Some(HLOCAL(admin_sid.0)));

        if dacl_res != WIN32_ERROR(0) {
            return Err(format!("SetNamedSecurityInfoW(dacl) failed: {}", dacl_res.0));
        }
        Ok(())
    }
}

fn reg_create_key(subkey: &str) -> Result<HKEY, String> {
    let wide = to_wide(subkey);
    unsafe {
        let mut hkey = HKEY::default();
        let err = RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(wide.as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_ALL_ACCESS,
            None,
            &mut hkey,
            None,
        );
        if err != WIN32_ERROR(0) {
            Err(format!("RegCreateKeyExW({subkey}) failed: {}", err.0))
        } else {
            Ok(hkey)
        }
    }
}

fn reg_set_sz(hkey: HKEY, name: &str, val: &str) -> Result<(), String> {
    let wide_name = to_wide(name);
    let data = encode_sz(val);
    unsafe {
        let err = RegSetValueExW(hkey, PCWSTR(wide_name.as_ptr()), None, REG_SZ, Some(&data));
        if err != WIN32_ERROR(0) {
            Err(format!("RegSetValueExW({name}) failed: {}", err.0))
        } else {
            Ok(())
        }
    }
}

fn reg_set_multi_sz(hkey: HKEY, name: &str, vals: &[String]) -> Result<(), String> {
    let wide_name = to_wide(name);
    let data = encode_multi_sz(vals);
    unsafe {
        let err = RegSetValueExW(
            hkey,
            PCWSTR(wide_name.as_ptr()),
            None,
            REG_MULTI_SZ,
            Some(&data),
        );
        if err != WIN32_ERROR(0) {
            Err(format!("RegSetValueExW({name}) failed: {}", err.0))
        } else {
            Ok(())
        }
    }
}

fn reg_set_dword(hkey: HKEY, name: &str, val: u32) -> Result<(), String> {
    let wide_name = to_wide(name);
    let bytes = val.to_le_bytes();
    unsafe {
        let err = RegSetValueExW(hkey, PCWSTR(wide_name.as_ptr()), None, REG_DWORD, Some(&bytes));
        if err != WIN32_ERROR(0) {
            Err(format!("RegSetValueExW({name}) failed: {}", err.0))
        } else {
            Ok(())
        }
    }
}

fn reg_query_sz(hkey: HKEY, name: &str) -> Option<String> {
    let wide_name = to_wide(name);
    unsafe {
        let mut ty = REG_VALUE_TYPE::default();
        let mut len = 0u32;
        if RegQueryValueExW(hkey, PCWSTR(wide_name.as_ptr()), None, Some(&mut ty), None, Some(&mut len))
            != WIN32_ERROR(0)
            || ty != REG_SZ
            || len == 0
        {
            return None;
        }
        let mut buf = vec![0u8; len as usize];
        if RegQueryValueExW(
            hkey,
            PCWSTR(wide_name.as_ptr()),
            None,
            Some(&mut ty),
            Some(buf.as_mut_ptr()),
            Some(&mut len),
        ) != WIN32_ERROR(0)
        {
            return None;
        }
        let u16s: Vec<u16> = buf[..len as usize]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let trimmed = u16s.split(|&c| c == 0).next().unwrap_or(&[]);
        Some(String::from_utf16_lossy(trimmed))
    }
}

fn reg_query_multi_sz(hkey: HKEY, name: &str) -> Option<Vec<String>> {
    let wide_name = to_wide(name);
    unsafe {
        let mut ty = REG_VALUE_TYPE::default();
        let mut len = 0u32;
        if RegQueryValueExW(hkey, PCWSTR(wide_name.as_ptr()), None, Some(&mut ty), None, Some(&mut len))
            != WIN32_ERROR(0)
            || ty != REG_MULTI_SZ
            || len == 0
        {
            return None;
        }
        let mut buf = vec![0u8; len as usize];
        if RegQueryValueExW(
            hkey,
            PCWSTR(wide_name.as_ptr()),
            None,
            Some(&mut ty),
            Some(buf.as_mut_ptr()),
            Some(&mut len),
        ) != WIN32_ERROR(0)
        {
            return None;
        }
        let u16s: Vec<u16> = buf[..len as usize]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        Some(
            u16s.split(|&c| c == 0)
                .filter(|s| !s.is_empty())
                .map(String::from_utf16_lossy)
                .collect(),
        )
    }
}

fn reg_query_dword(hkey: HKEY, name: &str) -> Option<u32> {
    let wide_name = to_wide(name);
    unsafe {
        let mut ty = REG_VALUE_TYPE::default();
        let mut val = 0u32;
        let mut len = std::mem::size_of::<u32>() as u32;
        if RegQueryValueExW(
            hkey,
            PCWSTR(wide_name.as_ptr()),
            None,
            Some(&mut ty),
            Some(&mut val as *mut u32 as *mut u8),
            Some(&mut len),
        ) == WIN32_ERROR(0)
            && ty == REG_DWORD
        {
            Some(val)
        } else {
            None
        }
    }
}

fn run_icacls(args: &[&str]) -> Result<(), String> {
    let out = Command::new("icacls")
        .args(args)
        .output()
        .map_err(|e| format!("Failed to run icacls: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let stdout = String::from_utf8_lossy(&out.stdout);
        return Err(format!("icacls failed: {stdout} {stderr}"));
    }
    Ok(())
}

fn stop_service(scm: windows::Win32::System::Services::SC_HANDLE, svc_name: &str) {
    unsafe {
        let name = to_wide(svc_name);
        if let Ok(svc) = OpenServiceW(
            scm,
            PCWSTR(name.as_ptr()),
            SERVICE_STOP | SERVICE_QUERY_STATUS,
        ) {
            let mut status = SERVICE_STATUS::default();
            let _ = ControlService(svc, SERVICE_CONTROL_STOP, &mut status);
            for _ in 0..40 {
                if QueryServiceStatus(svc, &mut status).is_ok()
                    && status.dwCurrentState == SERVICE_STOPPED
                {
                    break;
                }
                thread::sleep(Duration::from_millis(200));
            }
            let _ = CloseServiceHandle(svc);
        }
    }
}

fn start_service(scm: windows::Win32::System::Services::SC_HANDLE, svc_name: &str) -> Result<(), String> {
    unsafe {
        let name = to_wide(svc_name);
        let svc = OpenServiceW(
            scm,
            PCWSTR(name.as_ptr()),
            SERVICE_START | SERVICE_QUERY_STATUS,
        )
        .map_err(|e| format!("OpenServiceW({svc_name}) failed: {e}"))?;
        let mut status = SERVICE_STATUS::default();
        let res = StartServiceW(svc, None);
        if res.is_ok() {
            for _ in 0..40 {
                if QueryServiceStatus(svc, &mut status).is_ok()
                    && status.dwCurrentState == SERVICE_RUNNING
                {
                    break;
                }
                thread::sleep(Duration::from_millis(200));
            }
        }
        let _ = CloseServiceHandle(svc);
        res.map_err(|e| {
            let _ = Command::new("net").args(["start", svc_name]).status();
            format!("StartServiceW({svc_name}) warning: {e}")
        })
    }
}

fn restart_audiosrv() -> Result<(), String> {
    unsafe {
        let scm = OpenSCManagerW(None, None, SC_MANAGER_CONNECT)
            .map_err(|e| format!("OpenSCManagerW failed: {e}"))?;
        stop_service(scm, "Audiosrv");
        stop_service(scm, "AudioEndpointBuilder");
        let _ = start_service(scm, "AudioEndpointBuilder");
        let res = start_service(scm, "Audiosrv");
        let _ = CloseServiceHandle(scm);
        res
    }
}

fn backup_path_for(guid: &str) -> PathBuf {
    let clean: String = guid
        .chars()
        .filter(|c| c.is_ascii_hexdigit() || *c == '-')
        .collect();
    PathBuf::from(PROGRAM_DATA_DIR).join(format!("backup_{clean}.json"))
}

fn push_unique_ci(list: &mut Vec<String>, item: &str) {
    if !list.iter().any(|x| x.eq_ignore_ascii_case(item)) {
        list.push(item.to_string());
    }
}

pub fn cmd_status() {
    println!("Elevated (Admin): {}", if is_elevated() { "YES" } else { "NO" });
    println!("DLL path ({APO_INSTALL_DLL_PATH}): {}", Path::new(APO_INSTALL_DLL_PATH).exists());
    println!("COM/APO registered: {}", is_com_apo_registered());
    println!("DisableProtectedAudioDG=1: {}", is_protected_audiodg_disabled());
    println!("Shared ring ({SHARED_RING_FILE_PATH}): {}", Path::new(SHARED_RING_FILE_PATH).exists());
    println!("\nCapture devices:");
    for dev in enumerate_capture_devices() {
        let def = if dev.is_default { " [DEFAULT]" } else { "" };
        let inst = if dev.apo_installed { "[INSTALLED]" } else { "[NOT INSTALLED]" };
        println!("  {inst}{def} {} {}", dev.name, dev.guid);
    }
}

pub fn cmd_install_from_bytes(
    device_arg: Option<String>,
    dll_bytes: &[u8],
) -> Result<(), String> {
    let tmp = std::env::temp_dir().join(format!(
        "free_soundpad_apo_embedded_{}.dll",
        std::process::id()
    ));
    std::fs::write(&tmp, dll_bytes).map_err(|e| format!("เขียนไฟล์ DLL ชั่วคราวไม่สำเร็จ: {e}"))?;
    let res = cmd_install(device_arg, Some(tmp.clone()));
    let _ = std::fs::remove_file(&tmp);
    res
}

pub fn cmd_install(device_arg: Option<String>, dll_arg: Option<PathBuf>) -> Result<(), String> {
    if !is_elevated() {
        return Err(
            "ต้องรันด้วยสิทธิ์ Administrator (กรุณากดยืนยัน UAC หรือรันผ่านปุ่มติดตั้งในแอป / ไฟล์ _Admin.bat)"
                .to_string(),
        );
    }

    let src_dll = match dll_arg {
        Some(p) => p,
        None => env::current_exe()
            .map_err(|e| e.to_string())?
            .parent()
            .unwrap_or(Path::new("."))
            .join("free_soundpad_apo.dll"),
    };
    if !src_dll.exists() {
        return Err(format!("ไม่พบไฟล์ DLL: {}", src_dll.display()));
    }

    // 0) Ensure Audiosrv is running before enumerating capture devices (in case a prior run stopped it).
    let mut devices = enumerate_capture_devices();
    if devices.is_empty() {
        let _ = restart_audiosrv();
        thread::sleep(Duration::from_millis(500));
        devices = enumerate_capture_devices();
    }
    let target = match device_arg {
        Some(g) => devices
            .into_iter()
            .find(|d| d.guid.eq_ignore_ascii_case(&g))
            .ok_or_else(|| format!("ไม่พบไมโครโฟน GUID: {g}"))?,
        None => devices
            .into_iter()
            .next()
            .ok_or_else(|| "ไม่พบไมโครโฟนที่เปิดใช้งานอยู่".to_string())?,
    };

    // 1) Copy DLL to Program Files and grant read/execute to LOCAL SERVICE & App Packages.
    // Stop Audiosrv first if the DLL already exists so audiodg.exe releases its file lock.
    std::fs::create_dir_all(APO_INSTALL_DIR).map_err(|e| format!("mkdir {APO_INSTALL_DIR}: {e}"))?;
    if Path::new(APO_INSTALL_DLL_PATH).exists() {
        unsafe {
            if let Ok(scm) = OpenSCManagerW(None, None, SC_MANAGER_CONNECT) {
                stop_service(scm, "Audiosrv");
                let _ = CloseServiceHandle(scm);
            }
        }
        thread::sleep(Duration::from_millis(300));
    }
    std::fs::copy(&src_dll, APO_INSTALL_DLL_PATH)
        .map_err(|e| format!("copy DLL to {APO_INSTALL_DLL_PATH}: {e}"))?;
    run_icacls(&[
        APO_INSTALL_DIR,
        "/grant",
        "*S-1-5-19:(OI)(CI)RX", // LOCAL SERVICE
        "/grant",
        "*S-1-5-18:(OI)(CI)F",  // SYSTEM
        "/grant",
        "*S-1-5-32-545:(OI)(CI)RX", // Users
        "/grant",
        "*S-1-15-2-1:(OI)(CI)RX",   // ALL APPLICATION PACKAGES
    ])?;

    // 2) Pre-create shared ring file in ProgramData with Modify permission for Users + LOCAL SERVICE.
    std::fs::create_dir_all(PROGRAM_DATA_DIR)
        .map_err(|e| format!("mkdir {PROGRAM_DATA_DIR}: {e}"))?;
    let _ring = shared_ring::win::SharedRingFile::open_or_create(
        Path::new(SHARED_RING_FILE_PATH),
        48_000,
        2,
    )
    .map_err(|e| format!("create shared ring failed: {e}"))?;
    drop(_ring);
    run_icacls(&[
        PROGRAM_DATA_DIR,
        "/grant",
        "*S-1-5-19:(OI)(CI)M",     // LOCAL SERVICE
        "/grant",
        "*S-1-5-18:(OI)(CI)F",     // SYSTEM
        "/grant",
        "*S-1-5-32-544:(OI)(CI)F", // Administrators
        "/grant",
        "*S-1-5-32-545:(OI)(CI)M", // Users
    ])?;
    run_icacls(&[
        SHARED_RING_FILE_PATH,
        "/grant",
        "*S-1-5-19:M",
        "/grant",
        "*S-1-5-32-545:M",
    ])?;

    // 3) Register COM CLSID.
    let clsid_key_path = format!(r"SOFTWARE\Classes\CLSID\{CLSID_FREE_SOUNDPAD_APO_STR}");
    let h_clsid = reg_create_key(&clsid_key_path)?;
    reg_set_sz(h_clsid, "", "FreeSoundpad Mic Injector APO")?;
    unsafe { let _ = RegCloseKey(h_clsid); }

    let inproc_path = format!(r"{clsid_key_path}\InprocServer32");
    let h_inproc = reg_create_key(&inproc_path)?;
    reg_set_sz(h_inproc, "", APO_INSTALL_DLL_PATH)?;
    reg_set_sz(h_inproc, "ThreadingModel", "Both")?;
    unsafe { let _ = RegCloseKey(h_inproc); }

    // 4) Register APO metadata.
    let apo_key_path = format!(
        r"SOFTWARE\Classes\AudioEngine\AudioProcessingObjects\{CLSID_FREE_SOUNDPAD_APO_STR}"
    );
    let h_apo = reg_create_key(&apo_key_path)?;
    reg_set_sz(h_apo, "FriendlyName", "FreeSoundpad Mic Injector APO")?;
    reg_set_sz(h_apo, "Copyright", "MIT Open Source")?;
    reg_set_dword(h_apo, "MajorVersion", 1)?;
    reg_set_dword(h_apo, "MinorVersion", 0)?;
    reg_set_dword(h_apo, "Flags", 15)?; // APO_FLAG_INPLACE | APO_FLAG_DEFAULT
    reg_set_dword(h_apo, "MinInputConnections", 1)?;
    reg_set_dword(h_apo, "MaxInputConnections", 1)?;
    reg_set_dword(h_apo, "MinOutputConnections", 1)?;
    reg_set_dword(h_apo, "MaxOutputConnections", 1)?;
    reg_set_dword(h_apo, "MaxInstances", u32::MAX)?;
    reg_set_dword(h_apo, "NumAPOInterfaces", 1)?;
    reg_set_sz(h_apo, "APOInterface0", APO_IFACE_IAPO)?;
    unsafe { let _ = RegCloseKey(h_apo); }

    // 5) Allow unsigned user-mode APO in audiodg.exe (save old value in backup).
    let audio_key_path = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Audio";
    let h_audio = reg_create_key(audio_key_path)?;
    let prev_disable_dg = reg_query_dword(h_audio, "DisableProtectedAudioDG");
    reg_set_dword(h_audio, "DisableProtectedAudioDG", 1)?;
    unsafe { let _ = RegCloseKey(h_audio); }

    // 6) Target microphone already resolved in step 0 (before stopping Audiosrv).

    // 7) Take ownership of FxProperties and chain our APO safely.
    let fx_rel = format!(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Capture\{}\FxProperties",
        target.guid
    );
    take_fx_key_ownership(&fx_rel)?;
    let h_fx = reg_create_key(&fx_rel)?;

    let bpath = backup_path_for(&target.guid);
    if !bpath.exists() {
        let backup = FxBackup {
            guid: target.guid.clone(),
            association: reg_query_sz(h_fx, FX_ASSOCIATION_VALUE),
            single_sfx: reg_query_sz(h_fx, FX_SINGLE_SFX_VALUE),
            composite_sfx: reg_query_multi_sz(h_fx, FX_COMPOSITE_SFX_VALUE),
            sfx_modes: reg_query_multi_sz(h_fx, SFX_MODES_VALUE),
            disable_sysfx: reg_query_dword(h_fx, DISABLE_SYSFX_VALUE),
            prev_disable_protected_audiodg: prev_disable_dg,
        };
        let json = serde_json::to_string_pretty(&backup).map_err(|e| e.to_string())?;
        std::fs::write(&bpath, json).map_err(|e| format!("write backup: {e}"))?;
    }

    if reg_query_sz(h_fx, FX_ASSOCIATION_VALUE).is_none() {
        reg_set_sz(h_fx, FX_ASSOCIATION_VALUE, "{00000000-0000-0000-0000-000000000000}")?;
    }

    let mut chained = reg_query_multi_sz(h_fx, FX_COMPOSITE_SFX_VALUE).unwrap_or_default();
    if let Some(single) = reg_query_sz(h_fx, FX_SINGLE_SFX_VALUE) {
        if !single.trim().is_empty() {
            push_unique_ci(&mut chained, &single);
        }
    }
    push_unique_ci(&mut chained, CLSID_FREE_SOUNDPAD_APO_STR);
    if chained.len() == 1 {
        // Single SFX APO: use standard PKEY_FX_StreamEffectClsid (,5) like built-in Windows APOs.
        reg_set_sz(h_fx, FX_SINGLE_SFX_VALUE, CLSID_FREE_SOUNDPAD_APO_STR)?;
        unsafe {
            let wide_name = to_wide(FX_COMPOSITE_SFX_VALUE);
            let _ = RegDeleteValueW(h_fx, PCWSTR(wide_name.as_ptr()));
        }
    } else {
        // Chaining with an existing OEM SFX APO: use PKEY_CompositeFX_StreamEffectClsid (,13).
        unsafe {
            let wide_name = to_wide(FX_SINGLE_SFX_VALUE);
            let _ = RegDeleteValueW(h_fx, PCWSTR(wide_name.as_ptr()));
        }
        reg_set_multi_sz(h_fx, FX_COMPOSITE_SFX_VALUE, &chained)?;
    }

    let mut modes: Vec<String> = reg_query_multi_sz(h_fx, SFX_MODES_VALUE)
        .unwrap_or_default()
        .into_iter()
        // Remove RAW mode from SFX list (Windows forbids RAW on SFX).
        .filter(|m| !m.eq_ignore_ascii_case("{9E90EA20-B493-4FD1-A1A8-7E1361A956CF}"))
        .collect();
    for m in MODE_GUIDS {
        push_unique_ci(&mut modes, m);
    }
    reg_set_multi_sz(h_fx, SFX_MODES_VALUE, &modes)?;
    reg_set_dword(h_fx, DISABLE_SYSFX_VALUE, 0)?;

    unsafe { let _ = RegCloseKey(h_fx); }

    println!("ติดตั้ง APO เข้าไมค์ '{}' ({}) เรียบร้อย", target.name, target.guid);
    println!("กำลังรีสตาร์ตบริการเสียง Windows (Audiosrv)...");
    if let Err(e) = restart_audiosrv() {
        eprintln!("คำเตือน: {e}");
    }
    // Wait briefly for Windows Audio endpoints to finish re-enumerating after Audiosrv restarts.
    for _ in 0..16 {
        let devs = enumerate_capture_devices();
        if devs
            .iter()
            .any(|d| d.guid.eq_ignore_ascii_case(&target.guid) && d.apo_installed)
        {
            break;
        }
        thread::sleep(Duration::from_millis(250));
    }
    println!("เสร็จสมบูรณ์! เปิดแอป KADENCE แล้วเริ่มใช้งานได้เลยครับ");
    Ok(())
}

fn restore_device_fx(guid: &str) -> Result<(), String> {
    let fx_rel = format!(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Capture\{guid}\FxProperties"
    );
    take_fx_key_ownership(&fx_rel)?;
    let h_fx = reg_create_key(&fx_rel)?;
    let bpath = backup_path_for(guid);

    if bpath.exists() {
        let raw = std::fs::read_to_string(&bpath).map_err(|e| e.to_string())?;
        let backup: FxBackup = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
        restore_opt_sz(h_fx, FX_ASSOCIATION_VALUE, backup.association.as_deref());
        restore_opt_sz(h_fx, FX_SINGLE_SFX_VALUE, backup.single_sfx.as_deref());
        restore_opt_multi(h_fx, FX_COMPOSITE_SFX_VALUE, backup.composite_sfx.as_deref());
        restore_opt_multi(h_fx, SFX_MODES_VALUE, backup.sfx_modes.as_deref());
        restore_opt_dword(h_fx, DISABLE_SYSFX_VALUE, backup.disable_sysfx);

        if let Ok(h_audio) = reg_create_key(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Audio") {
            restore_opt_dword(
                h_audio,
                "DisableProtectedAudioDG",
                backup.prev_disable_protected_audiodg,
            );
            unsafe { let _ = RegCloseKey(h_audio); }
        }
        let _ = std::fs::remove_file(&bpath);
    } else if let Some(mut list) = reg_query_multi_sz(h_fx, FX_COMPOSITE_SFX_VALUE) {
        list.retain(|x| !x.eq_ignore_ascii_case(CLSID_FREE_SOUNDPAD_APO_STR));
        if list.is_empty() {
            unsafe {
                let w = to_wide(FX_COMPOSITE_SFX_VALUE);
                let _ = RegDeleteValueW(h_fx, PCWSTR(w.as_ptr()));
            }
        } else {
            reg_set_multi_sz(h_fx, FX_COMPOSITE_SFX_VALUE, &list)?;
        }
    }

    unsafe { let _ = RegCloseKey(h_fx); }
    Ok(())
}

fn restore_opt_sz(hkey: HKEY, name: &str, val: Option<&str>) {
    match val {
        Some(v) => { let _ = reg_set_sz(hkey, name, v); }
        None => unsafe {
            let w = to_wide(name);
            let _ = RegDeleteValueW(hkey, PCWSTR(w.as_ptr()));
        },
    }
}

fn restore_opt_multi(hkey: HKEY, name: &str, val: Option<&[String]>) {
    match val {
        Some(v) => { let _ = reg_set_multi_sz(hkey, name, v); }
        None => unsafe {
            let w = to_wide(name);
            let _ = RegDeleteValueW(hkey, PCWSTR(w.as_ptr()));
        },
    }
}

fn restore_opt_dword(hkey: HKEY, name: &str, val: Option<u32>) {
    match val {
        Some(v) => { let _ = reg_set_dword(hkey, name, v); }
        None => unsafe {
            let w = to_wide(name);
            let _ = RegDeleteValueW(hkey, PCWSTR(w.as_ptr()));
        },
    }
}

fn delete_reg_tree(parent_rel: &str, child_name: &str) {
    let wp = to_wide(parent_rel);
    let wc = to_wide(child_name);
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(wp.as_ptr()),
            None,
            KEY_SET_VALUE | KEY_READ,
            &mut hkey,
        ) == WIN32_ERROR(0)
        {
            let _ = RegDeleteTreeW(hkey, PCWSTR(wc.as_ptr()));
            let _ = RegCloseKey(hkey);
        }
    }
}

pub fn cmd_uninstall(device_arg: Option<String>) -> Result<(), String> {
    if !is_elevated() {
        return Err("ต้องรันด้วยสิทธิ์ Administrator เพื่อถอนการติดตั้ง APO".to_string());
    }

    if let Some(guid) = device_arg {
        restore_device_fx(&guid)?;
    } else {
        for dev in enumerate_capture_devices() {
            if dev.apo_installed || backup_path_for(&dev.guid).exists() {
                let _ = restore_device_fx(&dev.guid);
            }
        }
    }

    delete_reg_tree(
        r"SOFTWARE\Classes\AudioEngine\AudioProcessingObjects",
        CLSID_FREE_SOUNDPAD_APO_STR,
    );
    delete_reg_tree(r"SOFTWARE\Classes\CLSID", CLSID_FREE_SOUNDPAD_APO_STR);

    println!("กำลังรีสตาร์ตบริการเสียง Windows (Audiosrv) เพื่อปลดไฟล์ DLL...");
    let _ = restart_audiosrv();

    if Path::new(APO_INSTALL_DLL_PATH).exists() {
        let _ = std::fs::remove_file(APO_INSTALL_DLL_PATH);
    }
    println!("ถอนการติดตั้ง FreeSoundpad APO เรียบร้อยแล้ว");
    Ok(())
}

pub fn run_cli() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    let cmd = args.get(1).map(String::as_str).unwrap_or("status");

    let mut device = None;
    let mut dll = None;
    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--device" if i + 1 < args.len() => {
                device = Some(args[i + 1].clone());
                i += 2;
            }
            "--dll" if i + 1 < args.len() => {
                dll = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            _ => i += 1,
        }
    }

    let result = match cmd {
        "status" => {
            cmd_status();
            Ok(())
        }
        "install" => cmd_install(device, dll),
        "uninstall" => cmd_uninstall(device),
        other => Err(format!("ไม่รู้จักคำสั่ง: {other} (ใช้ status | install | uninstall)")),
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("ERROR: {msg}");
            ExitCode::from(2)
        }
    }
}
