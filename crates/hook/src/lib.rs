// SPDX-License-Identifier: GPL-3.0-only
//! The DLL the starter loads into a game: the game's clock reads the date it was given. Each clock call Windows offers
//! a program is hooked where kernel32 and the C runtime reach it (kernelbase.dll, and NtQuerySystemTime in ntdll.dll):
//! the real UTC time moves the date on from the moment the starter ran (or the date stays put, with CLOCKBLOCKER_FIXED).
//! A process the game starts (its launcher's game, say) gets the DLL as well, with the same clock.
//! Without CLOCKBLOCKER_DATE the DLL changes nothing.

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::OnceLock;

use clockblocker_shared as shared;
use retour::{Function, RawDetour};
use windows_sys::core::{PCSTR, PCWSTR, PWSTR};
use windows_sys::Win32::Foundation::{BOOL, FILETIME, HMODULE, SYSTEMTIME, TRUE};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::SystemServices::DLL_PROCESS_ATTACH;
use windows_sys::Win32::System::Threading::{
    ResumeThread, TerminateProcess, CREATE_SUSPENDED, PROCESS_CREATION_FLAGS, PROCESS_INFORMATION, STARTUPINFOA, STARTUPINFOW,
};
use windows_sys::Win32::Storage::FileSystem::FileTimeToLocalFileTime;
use windows_sys::Win32::System::Time::FileTimeToSystemTime;

type TimeAsFileTime = unsafe extern "system" fn(*mut FILETIME);
type TimeAsSystemTime = unsafe extern "system" fn(*mut SYSTEMTIME);
type NtQuerySystemTime = unsafe extern "system" fn(*mut i64) -> i32;
type CreateProcessW = unsafe extern "system" fn(PCWSTR, PWSTR, *const SECURITY_ATTRIBUTES, *const SECURITY_ATTRIBUTES, BOOL,
    PROCESS_CREATION_FLAGS, *const c_void, PCWSTR, *const STARTUPINFOW, *mut PROCESS_INFORMATION) -> BOOL;
type CreateProcessA = unsafe extern "system" fn(PCSTR, *mut u8, *const SECURITY_ATTRIBUTES, *const SECURITY_ATTRIBUTES, BOOL,
    PROCESS_CREATION_FLAGS, *const c_void, PCSTR, *const STARTUPINFOA, *mut PROCESS_INFORMATION) -> BOOL;

/// The date the game sees.
struct Clock {
    /// The date, as UTC FILETIME ticks.
    date: i64,
    /// The real UTC time the date stands for.
    epoch: i64,
    fixed: bool,
    /// The real UTC time from which this program reads the real time again.
    until: Option<i64>,
}

static CLOCK: OnceLock<Clock> = OnceLock::new();
static SELF_PATH: OnceLock<PathBuf> = OnceLock::new();
// The real functions, through the hooks' trampolines.
static REAL_PRECISE: OnceLock<TimeAsFileTime> = OnceLock::new();
static REAL_CREATE_W: OnceLock<CreateProcessW> = OnceLock::new();
static REAL_CREATE_A: OnceLock<CreateProcessA> = OnceLock::new();

thread_local! {
    /// Set while this thread loads the DLL into a new process: the helper it may start for that (the other
    /// architecture's starter) is not loaded itself, or each helper would start the next.
    static LOADING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The real UTC time, in FILETIME ticks.
fn real_now() -> i64 {
    let mut now = shared::filetime(0);
    unsafe {
        match REAL_PRECISE.get() {
            Some(real) => real(&mut now),
            None => windows_sys::Win32::System::SystemInformation::GetSystemTimePreciseAsFileTime(&mut now),
        }
    }
    shared::ticks(now)
}

/// What the game reads as the UTC time now.
fn fake_now() -> i64 {
    let clock = CLOCK.get().expect("the clock is set before any hook");
    if clock.fixed && clock.until.is_none() {
        return clock.date;
    }
    let now = real_now();
    match clock.until {
        Some(until) if now >= until => now,
        _ if clock.fixed => clock.date,
        _ => clock.date + (now - clock.epoch),
    }
}

unsafe extern "system" fn fake_filetime(out: *mut FILETIME) {
    if !out.is_null() {
        *out = shared::filetime(fake_now());
    }
}

unsafe extern "system" fn fake_system_time(out: *mut SYSTEMTIME) {
    if !out.is_null() {
        FileTimeToSystemTime(&shared::filetime(fake_now()), out);
    }
}

unsafe extern "system" fn fake_local_time(out: *mut SYSTEMTIME) {
    if out.is_null() {
        return;
    }
    let mut local = shared::filetime(0);
    FileTimeToLocalFileTime(&shared::filetime(fake_now()), &mut local);
    FileTimeToSystemTime(&local, out);
}

unsafe extern "system" fn fake_nt_query_system_time(out: *mut i64) -> i32 {
    if out.is_null() {
        return 0xC000_0005u32 as i32; // STATUS_ACCESS_VIOLATION, as the real call
    }
    *out = fake_now();
    0
}

/// A process the game starts gets the DLL too, before it runs: it is created suspended, loaded, then let go (unless
/// the game asked for it suspended).
unsafe fn after_create(created: BOOL, flags: PROCESS_CREATION_FLAGS, info: *mut PROCESS_INFORMATION) -> BOOL {
    if created == 0 || info.is_null() {
        return created;
    }
    let info = &*info;
    if let Some(dll) = SELF_PATH.get() {
        LOADING.set(true);
        let loaded = shared::load_hook(info.hProcess, info.dwProcessId, dll);
        LOADING.set(false);
        if loaded.is_err() {
            // A process that cannot get the date is not left running with the real one.
            TerminateProcess(info.hProcess, 1);
            return 0;
        }
    }
    if flags & CREATE_SUSPENDED == 0 {
        ResumeThread(info.hThread);
    }
    created
}

unsafe extern "system" fn hooked_create_w(app: PCWSTR, cmd: PWSTR, pa: *const SECURITY_ATTRIBUTES, ta: *const SECURITY_ATTRIBUTES,
    inherit: BOOL, flags: PROCESS_CREATION_FLAGS, env: *const c_void, dir: PCWSTR, si: *const STARTUPINFOW,
    info: *mut PROCESS_INFORMATION) -> BOOL
{
    let real = REAL_CREATE_W.get().expect("set with its hook");
    if LOADING.get() {
        return real(app, cmd, pa, ta, inherit, flags, env, dir, si, info);
    }
    after_create(real(app, cmd, pa, ta, inherit, flags | CREATE_SUSPENDED, env, dir, si, info), flags, info)
}

unsafe extern "system" fn hooked_create_a(app: PCSTR, cmd: *mut u8, pa: *const SECURITY_ATTRIBUTES, ta: *const SECURITY_ATTRIBUTES,
    inherit: BOOL, flags: PROCESS_CREATION_FLAGS, env: *const c_void, dir: PCSTR, si: *const STARTUPINFOA,
    info: *mut PROCESS_INFORMATION) -> BOOL
{
    let real = REAL_CREATE_A.get().expect("set with its hook");
    if LOADING.get() {
        return real(app, cmd, pa, ta, inherit, flags, env, dir, si, info);
    }
    after_create(real(app, cmd, pa, ta, inherit, flags | CREATE_SUSPENDED, env, dir, si, info), flags, info)
}

/// Hooks the function where kernelbase.dll (else the given module) has it, and returns the real function. The hook is
/// never removed: it lasts as long as the process.
unsafe fn hook<T: Function>(modules: &[&str], name: &[u8], detour: T) -> Option<T> {
    for module in modules {
        let handle = GetModuleHandleW(shared::wide(module).as_ptr());
        if handle.is_null() {
            continue;
        }
        let Some(target) = GetProcAddress(handle, name.as_ptr()) else { continue };
        let Ok(hook) = RawDetour::new(target as *const (), detour.to_ptr()) else { continue };
        if hook.enable().is_err() {
            continue;
        }
        let real = T::from_ptr(hook.trampoline() as *const ());
        Box::leak(Box::new(hook));
        return Some(real);
    }
    None
}

unsafe fn install(module: HMODULE) {
    shared::Handover::receive(); // a program that already ran when it got the DLL
    let number = |name| std::env::var(name).ok().and_then(|value| value.parse::<i64>().ok());
    let Some(date) = number(shared::ENV_DATE) else { return };
    let epoch = number(shared::ENV_EPOCH).unwrap_or_else(real_now);
    let until = number(shared::ENV_RETURN).map(|seconds| real_now().saturating_add(seconds.saturating_mul(10_000_000)));
    let fixed = std::env::var(shared::ENV_FIXED).is_ok_and(|v| v == "1");
    let _ = CLOCK.set(Clock { date, epoch, fixed, until });

    let mut path = vec![0u16; 32768];
    let length = GetModuleFileNameW(module, path.as_mut_ptr(), path.len() as u32) as usize;
    let _ = SELF_PATH.set(PathBuf::from(String::from_utf16_lossy(&path[..length])));

    const KB: &[&str] = &["kernelbase.dll", "kernel32.dll"];
    // The precise call first: the others are answered from its real result.
    if let Some(real) = hook::<TimeAsFileTime>(KB, b"GetSystemTimePreciseAsFileTime\0", fake_filetime) {
        let _ = REAL_PRECISE.set(real);
    }
    hook::<TimeAsFileTime>(KB, b"GetSystemTimeAsFileTime\0", fake_filetime);
    hook::<TimeAsSystemTime>(KB, b"GetSystemTime\0", fake_system_time);
    hook::<TimeAsSystemTime>(KB, b"GetLocalTime\0", fake_local_time);
    hook::<NtQuerySystemTime>(&["ntdll.dll"], b"NtQuerySystemTime\0", fake_nt_query_system_time);
    if let Some(real) = hook::<CreateProcessW>(KB, b"CreateProcessW\0", hooked_create_w) {
        let _ = REAL_CREATE_W.set(real);
    }
    if let Some(real) = hook::<CreateProcessA>(KB, b"CreateProcessA\0", hooked_create_a) {
        let _ = REAL_CREATE_A.set(real);
    }
}

#[no_mangle]
pub unsafe extern "system" fn DllMain(module: HMODULE, reason: u32, _reserved: *mut c_void) -> BOOL {
    if reason == DLL_PROCESS_ATTACH {
        install(module);
    }
    TRUE
}
