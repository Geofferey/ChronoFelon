// SPDX-License-Identifier: GPL-3.0-only
//! What the starter (clockblocker.exe) and the hook DLL share: the settings they pass through the environment, the
//! date they parse, the names of their files, and how the DLL is loaded into a process of either architecture.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, INVALID_HANDLE_VALUE, SYSTEMTIME, WAIT_OBJECT_0};
use windows_sys::Win32::Security::{
    InitializeSecurityDescriptor, SetSecurityDescriptorDacl, SECURITY_ATTRIBUTES, SECURITY_DESCRIPTOR,
};
use windows_sys::Win32::System::Diagnostics::Debug::WriteProcessMemory;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Module32FirstW, Module32NextW, MODULEENTRY32W, TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, VirtualAllocEx, VirtualFreeEx, FILE_MAP_READ,
    FILE_MAP_WRITE, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE,
};
use windows_sys::Win32::System::SystemInformation::IMAGE_FILE_MACHINE_UNKNOWN;
use windows_sys::Win32::System::Threading::{
    CreateProcessW, CreateRemoteThread, GetExitCodeThread, IsWow64Process2, WaitForSingleObject, CREATE_NO_WINDOW,
    PROCESS_INFORMATION, STARTUPINFOW,
};
use windows_sys::Win32::System::Time::{
    FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTime, TzSpecificLocalTimeToSystemTime,
};

/// The date the game sees at the moment ENV_EPOCH, as UTC FILETIME ticks.
pub const ENV_DATE: &str = "CLOCKBLOCKER_DATE";
/// "1": the clock stays at the date. Otherwise it moves on from the date, as RunAsDate's /movetime.
pub const ENV_FIXED: &str = "CLOCKBLOCKER_FIXED";
/// Seconds after which a program reads the real time again, counted from its own start. Unset: it never does.
pub const ENV_RETURN: &str = "CLOCKBLOCKER_RETURN_AFTER";
/// Every setting above and below, as they are handed to a program that already runs (see [`Handover`]).
const SETTINGS: [&str; 4] = [ENV_DATE, ENV_EPOCH, ENV_FIXED, ENV_RETURN];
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
    local_to_ticks(&SYSTEMTIME {
        wYear: year, wMonth: month, wDayOfWeek: 0, wDay: day,
        wHour: hour, wMinute: minute, wSecond: second, wMilliseconds: 0,
    })
}

fn local_to_ticks(local: &SYSTEMTIME) -> Option<i64> {
    let mut utc = *local;
    let mut out = filetime(0);
    // The time zone's rule for that date (summer time included), not today's offset.
    unsafe {
        if TzSpecificLocalTimeToSystemTime(std::ptr::null(), local, &mut utc) == 0 || SystemTimeToFileTime(&utc, &mut out) == 0 {
            return None;
        }
    }
    Some(ticks(out))
}

/// `now` moved by an offset such as `-1days`, `+3months` or `-90minutes`: seconds, minutes, hours, days, months or years.
/// A month or year keeps the local day and time (the last day of a shorter month). None when it is not an offset, or
/// leaves the dates Windows knows.
pub fn offset_date(now: i64, offset: &str) -> Option<i64> {
    let split = offset.find(|c: char| c.is_ascii_alphabetic())?;
    let amount: i64 = offset[..split].trim().parse().ok()?;
    let unit = offset[split..].to_ascii_lowercase();
    const SECOND: i64 = 10_000_000;
    let seconds = match unit.trim_end_matches('s') {
        "second" => 1,
        "minute" => 60,
        "hour" => 3600,
        "day" => 86_400,
        "month" => return offset_months(now, amount),
        "year" => return offset_months(now, amount.checked_mul(12)?),
        _ => return None,
    };
    let moved = now.checked_add(amount.checked_mul(seconds * SECOND)?)?;
    let mut check: SYSTEMTIME = unsafe { std::mem::zeroed() };
    (moved > 0 && unsafe { FileTimeToSystemTime(&filetime(moved), &mut check) } != 0).then_some(moved)
}

fn offset_months(now: i64, months: i64) -> Option<i64> {
    let mut utc: SYSTEMTIME = unsafe { std::mem::zeroed() };
    let mut local = utc;
    unsafe {
        if FileTimeToSystemTime(&filetime(now), &mut utc) == 0 || SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) == 0 {
            return None;
        }
    }
    let month = (local.wYear as i64 * 12 + local.wMonth as i64 - 1).checked_add(months)?;
    let year = month.div_euclid(12);
    if !(1601..=30827).contains(&year) {
        return None;
    }
    (local.wYear, local.wMonth) = (year as u16, month.rem_euclid(12) as u16 + 1);
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match local.wMonth { 2 => if leap { 29 } else { 28 }, 4 | 6 | 9 | 11 => 30, _ => 31 };
    local.wDay = local.wDay.min(days);
    local_to_ticks(&local)
}

/// The settings for a program that already runs: it has no environment from the starter, so they wait in shared memory
/// named after its process id, which the DLL reads as it loads. It goes when this is dropped.
pub struct Handover(HANDLE);

const HANDOVER_SIZE: usize = 1024;

fn handover_name(pid: u32) -> Vec<u16> {
    wide(format!("Local\\ClockBlocker-{pid}"))
}

impl Handover {
    /// This process's own settings, for the process `pid`.
    pub fn new(pid: u32) -> Result<Self, String> {
        let text: String = SETTINGS.iter()
            .filter_map(|name| std::env::var(name).ok().map(|value| format!("{name}={value}\n"))).collect();
        assert!(text.len() < HANDOVER_SIZE);
        unsafe {
            // No access list: a starter that runs as administrator hands over to a program that does not.
            let mut descriptor: SECURITY_DESCRIPTOR = std::mem::zeroed();
            let descriptor_ptr = (&mut descriptor as *mut SECURITY_DESCRIPTOR).cast();
            if InitializeSecurityDescriptor(descriptor_ptr, 1) == 0 || SetSecurityDescriptorDacl(descriptor_ptr, 1, std::ptr::null(), 0) == 0 {
                return Err(format!("could not prepare the settings ({})", last_error()));
            }
            let attributes = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: descriptor_ptr, bInheritHandle: 0,
            };
            let mapping = CreateFileMappingW(INVALID_HANDLE_VALUE, &attributes, PAGE_READWRITE, 0, HANDOVER_SIZE as u32, handover_name(pid).as_ptr());
            if mapping.is_null() {
                return Err(format!("could not hand over the settings ({})", last_error()));
            }
            let handover = Handover(mapping);
            let view = MapViewOfFile(mapping, FILE_MAP_WRITE, 0, 0, HANDOVER_SIZE);
            if view.Value.is_null() {
                return Err(format!("could not hand over the settings ({})", last_error()));
            }
            let bytes = std::slice::from_raw_parts_mut(view.Value.cast::<u8>(), HANDOVER_SIZE);
            bytes.fill(0);
            bytes[..text.len()].copy_from_slice(text.as_bytes());
            UnmapViewOfFile(view);
            Ok(handover)
        }
    }

    /// In the program: takes the settings that wait for it into its environment, where programs it starts find them too.
    pub fn receive() {
        unsafe {
            let mapping = OpenFileMappingW(FILE_MAP_READ, 0, handover_name(std::process::id()).as_ptr());
            if mapping.is_null() {
                return;
            }
            let view = MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, HANDOVER_SIZE);
            if !view.Value.is_null() {
                let text = String::from_utf8_lossy(std::slice::from_raw_parts(view.Value.cast::<u8>(), HANDOVER_SIZE)).into_owned();
                for (name, value) in text.trim_end_matches('\0').lines().filter_map(|line| line.split_once('=')) {
                    if SETTINGS.contains(&name) {
                        std::env::set_var(name, value);
                    }
                }
                UnmapViewOfFile(view);
            }
            CloseHandle(mapping);
        }
    }
}

impl Drop for Handover {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

/// True when the process already has the hook DLL: its clock was set when that loaded, and cannot be set again.
pub fn has_hook(pid: u32) -> bool {
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid);
        if snapshot == INVALID_HANDLE_VALUE {
            return false;
        }
        let mut entry: MODULEENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<MODULEENTRY32W>() as u32;
        let mut found = false;
        let mut more = Module32FirstW(snapshot, &mut entry) != 0;
        while more && !found {
            let length = entry.szModule.iter().position(|&c| c == 0).unwrap_or(entry.szModule.len());
            let name = String::from_utf16_lossy(&entry.szModule[..length]);
            found = name.eq_ignore_ascii_case(DLL_X64) || name.eq_ignore_ascii_case(DLL_X86);
            more = Module32NextW(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
        found
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offsets() {
        let at = |text| parse_local_date(text).unwrap();
        let from = at("2024-03-31T12:30:00");
        assert_eq!(offset_date(from, "-1months"), Some(at("2024-02-29T12:30:00")));
        assert_eq!(offset_date(from, "-13months"), Some(at("2023-02-28T12:30:00")));
        assert_eq!(offset_date(from, "+9month"), Some(at("2024-12-31T12:30:00")));
        assert_eq!(offset_date(at("2024-02-29"), "-1year"), Some(at("2023-02-28")));
        assert_eq!(offset_date(from, "-2days"), Some(from - 2 * 864_000_000_000));
        assert_eq!(offset_date(from, "-90minutes"), Some(from - 54_000_000_000));
        for bad in ["", "days", "-1", "-1weeks", "1.5days", "-900years", "-99999999999999999days"] {
            assert_eq!(offset_date(from, bad), None, "{bad}");
        }
    }
}
