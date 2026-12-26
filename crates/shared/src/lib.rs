// SPDX-License-Identifier: GPL-3.0-only
//! What the starter (clockblocker.exe) and the hook DLL share: the settings they pass through the environment, the
//! date they parse, the names of their files, and how the DLL is loaded into a process of either architecture.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, SYSTEMTIME, WAIT_OBJECT_0};
use windows_sys::Win32::System::Diagnostics::Debug::WriteProcessMemory;
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Memory::{VirtualAllocEx, VirtualFreeEx, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE};
use windows_sys::Win32::System::SystemInformation::IMAGE_FILE_MACHINE_UNKNOWN;
use windows_sys::Win32::System::Threading::{
    CreateProcessW, CreateRemoteThread, GetExitCodeThread, IsWow64Process2, WaitForSingleObject, CREATE_NO_WINDOW,
    PROCESS_INFORMATION, STARTUPINFOW,
};
use windows_sys::Win32::System::Time::{SystemTimeToFileTime, TzSpecificLocalTimeToSystemTime};

/// The date the game sees, in local time: `YYYY-MM-DDTHH:MM:SS` (a space works in place of the T).
pub const ENV_DATE: &str = "CLOCKBLOCKER_DATE";
/// "1": the clock stays at the date. Otherwise it moves on from the date, as RunAsDate's /movetime.
pub const ENV_FIXED: &str = "CLOCKBLOCKER_FIXED";
/// The real UTC time (FILETIME ticks) the date stands for, set once by the starter: a launcher and the game it starts
/// later then share one clock.
pub const ENV_EPOCH: &str = "CLOCKBLOCKER_EPOCH";

pub const DLL_X64: &str = "clockblocker_x64.dll";
pub const DLL_X86: &str = "clockblocker_x86.dll";
pub const EXE_X64: &str = "clockblocker.exe";
pub const EXE_X86: &str = "clockblocker-x86.exe";

/// True in the 32-bit build of either part.
pub const IS_X86: bool = cfg!(target_pointer_width = "32");

/// Null-terminated UTF-16, for the Win32 calls.
pub fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain(std::iter::once(0)).collect()
}

pub fn ticks(time: FILETIME) -> i64 {
    ((time.dwHighDateTime as i64) << 32) | time.dwLowDateTime as i64
}

pub fn filetime(ticks: i64) -> FILETIME {
    FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 }
}

/// A local date and time, `YYYY-MM-DDTHH:MM:SS` or `YYYY-MM-DD HH:MM:SS` (seconds and time optional), as UTC FILETIME
/// ticks. None when it is not a date Windows can convert.
pub fn parse_local_date(text: &str) -> Option<i64> {
    let text = text.trim();
    let (date, time) = text.split_once(['T', ' ']).unwrap_or((text, "00:00:00"));
    let mut d = date.split('-').map(|p| p.parse::<u16>().ok());
    let (year, month, day) = (d.next()??, d.next()??, d.next()??);
    if d.next().is_some() {
        return None;
    }
    let mut t = time.split(':').map(|p| p.parse::<u16>().ok());
    let (hour, minute) = (t.next()??, t.next().unwrap_or(Some(0))?);
    let second = t.next().unwrap_or(Some(0))?;
    if t.next().is_some() || !(1601..=30827).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day)
        || hour > 23 || minute > 59 || second > 59
    {
        return None;
    }
    let local = SYSTEMTIME {
        wYear: year, wMonth: month, wDayOfWeek: 0, wDay: day,
        wHour: hour, wMinute: minute, wSecond: second, wMilliseconds: 0,
    };
    let mut utc = local;
    let mut out = filetime(0);
    // The time zone's rule for that date (summer time included), not today's offset.
    unsafe {
        if TzSpecificLocalTimeToSystemTime(std::ptr::null(), &local, &mut utc) == 0 || SystemTimeToFileTime(&utc, &mut out) == 0 {
            return None;
        }
    }
    Some(ticks(out))
}

/// The files next to this one: the starter of the other architecture, and the DLL of either.
pub fn sibling(name: &str) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    sibling_of(&exe, name)
}

pub fn sibling_of(file: &Path, name: &str) -> Option<PathBuf> {
    let path = file.parent()?.join(name);
    path.is_file().then_some(path)
}

/// True when the process runs as 32-bit on this 64-bit Windows (WOW64).
pub fn is_32bit(process: HANDLE) -> Result<bool, String> {
    let (mut machine, mut native) = (0u16, 0u16);
    if unsafe { IsWow64Process2(process, &mut machine, &mut native) } == 0 {
        return Err(format!("could not read the process's architecture ({})", last_error()));
    }
    Ok(machine != IMAGE_FILE_MACHINE_UNKNOWN)
}

/// Loads <paramref name="dll"/> into the process: its path is written there and LoadLibraryW runs on a thread of its
/// own. The DLL must match the process's architecture, which must be this one's (LoadLibraryW's address is shared).
pub fn load_into(process: HANDLE, dll: &Path) -> Result<(), String> {
    let path = wide(dll);
    let bytes = path.len() * 2;
    unsafe {
        let remote = VirtualAllocEx(process, std::ptr::null(), bytes, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        if remote.is_null() {
            return Err(format!("could not reserve memory in the game ({})", last_error()));
        }
        let result = (|| {
            if WriteProcessMemory(process, remote, path.as_ptr().cast(), bytes, std::ptr::null_mut()) == 0 {
                return Err(format!("could not write the DLL's path into the game ({})", last_error()));
            }
            let kernel32 = GetModuleHandleW(wide("kernel32.dll").as_ptr());
            let load = GetProcAddress(kernel32, b"LoadLibraryW\0".as_ptr()).ok_or("LoadLibraryW was not found")?;
            let thread = CreateRemoteThread(process, std::ptr::null(), 0, Some(std::mem::transmute(load)), remote, 0, std::ptr::null_mut());
            if thread.is_null() {
                return Err(format!("could not start the DLL in the game ({})", last_error()));
            }
            let waited = WaitForSingleObject(thread, 30_000);
            let mut code = 0u32;
            GetExitCodeThread(thread, &mut code);
            CloseHandle(thread);
            if waited != WAIT_OBJECT_0 {
                return Err("the game did not load the DLL within 30 seconds".into());
            }
            // LoadLibraryW's result: the DLL's base (cut to 32 bits), 0 when it was not loaded.
            if code == 0 {
                return Err(format!("the game could not load {}", dll.display()));
            }
            Ok(())
        })();
        VirtualFreeEx(process, remote, 0, MEM_RELEASE);
        result
    }
}

/// Loads the hook DLL of the process's architecture into it. A process of the other architecture is handed to the
/// other starter (`--load <pid>`), next to this file.
pub fn load_hook(process: HANDLE, pid: u32, beside: &Path) -> Result<(), String> {
    let target_x86 = is_32bit(process)?;
    let dll_name = if target_x86 { DLL_X86 } else { DLL_X64 };
    let dll = sibling_of(beside, dll_name).ok_or_else(|| format!("{dll_name} is missing next to {}", beside.display()))?;
    if target_x86 == IS_X86 {
        return load_into(process, &dll);
    }
    let helper_name = if target_x86 { EXE_X86 } else { EXE_X64 };
    let helper = sibling_of(beside, helper_name).ok_or_else(|| format!("{helper_name} is missing next to {}", beside.display()))?;
    let mut command = wide(format!("\"{}\" --load {pid}", helper.display()));
    unsafe {
        let mut startup: STARTUPINFOW = std::mem::zeroed();
        startup.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        let mut info: PROCESS_INFORMATION = std::mem::zeroed();
        if CreateProcessW(std::ptr::null(), command.as_mut_ptr(), std::ptr::null(), std::ptr::null(), 0, CREATE_NO_WINDOW,
            std::ptr::null(), std::ptr::null(), &startup, &mut info) == 0
        {
            return Err(format!("could not start {helper_name} ({})", last_error()));
        }
        CloseHandle(info.hThread);
        WaitForSingleObject(info.hProcess, 60_000);
        let mut code = 1u32;
        windows_sys::Win32::System::Threading::GetExitCodeProcess(info.hProcess, &mut code);
        CloseHandle(info.hProcess);
        if code != 0 {
            return Err(format!("{helper_name} could not load the DLL (exit code {code})"));
        }
    }
    Ok(())
}

pub fn last_error() -> String {
    std::io::Error::last_os_error().to_string()
}
