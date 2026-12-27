// SPDX-License-Identifier: GPL-3.0-only
//! A test program: prints the date each clock call answers, one line each, so a test can see the date arrive.
//!
//!   clock-check.exe              the clock calls, in this process
//!   clock-check.exe --again N    waits N seconds first, then prints them a second time, and its folder
//!   clock-check.exe --spawn X    then starts X (with its own arguments after it) and waits for it, as a launcher does

use clockblocker_shared as shared;
use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, SYSTEMTIME};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime, GetSystemTimeAsFileTime, GetSystemTimePreciseAsFileTime};
use windows_sys::Win32::System::Threading::{CreateProcessW, WaitForSingleObject, INFINITE, PROCESS_INFORMATION, STARTUPINFOW};
use windows_sys::Win32::System::Time::FileTimeToSystemTime;

fn show(source: &str, time: SYSTEMTIME) {
    println!("{} {source}: {:04}-{:02}-{:02} {:02}:{:02}:{:02}", if shared::IS_X86 { "x86" } else { "x64" },
        time.wYear, time.wMonth, time.wDay, time.wHour, time.wMinute, time.wSecond);
}

fn from_ticks(ticks: i64) -> SYSTEMTIME {
    let mut out: SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe { FileTimeToSystemTime(&shared::filetime(ticks), &mut out) };
    out
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    show_all();
    if let Some(seconds) = args.iter().position(|a| a == "--again").and_then(|i| args.get(i + 1)?.parse().ok()) {
        std::thread::sleep(std::time::Duration::from_secs(seconds));
        println!("again");
        show_all();
        println!("folder: {}", std::env::current_dir().map(|d| d.display().to_string()).unwrap_or_default());
    }
    spawn(&args);
}

fn show_all() {
    unsafe {
        let mut ft: FILETIME = std::mem::zeroed();
        GetSystemTimeAsFileTime(&mut ft);
        show("GetSystemTimeAsFileTime (UTC)", from_ticks(shared::ticks(ft)));
        GetSystemTimePreciseAsFileTime(&mut ft);
        show("GetSystemTimePreciseAsFileTime (UTC)", from_ticks(shared::ticks(ft)));
        let mut st: SYSTEMTIME = std::mem::zeroed();
        GetSystemTime(&mut st);
        show("GetSystemTime (UTC)", st);
        GetLocalTime(&mut st);
        show("GetLocalTime (local)", st);
        let ntdll = GetModuleHandleW(shared::wide("ntdll.dll").as_ptr());
        if let Some(query) = GetProcAddress(ntdll, b"NtQuerySystemTime\0".as_ptr()) {
            let query: unsafe extern "system" fn(*mut i64) -> i32 = std::mem::transmute(query);
            let mut ticks = 0i64;
            query(&mut ticks);
            show("NtQuerySystemTime (UTC)", from_ticks(ticks));
        }
    }
    // Rust's own clock, as a game's runtime library reads it.
    let unix = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    show("SystemTime::now (UTC)", from_ticks(unix * 10_000_000 + 116_444_736_000_000_000));
}

fn spawn(args: &[String]) {
    if let Some(i) = args.iter().position(|a| a == "--spawn") {
        let rest = args[i + 1..].iter().map(|a| format!("\"{a}\"")).collect::<Vec<_>>().join(" ");
        let mut command = shared::wide(rest);
        unsafe {
            let mut startup: STARTUPINFOW = std::mem::zeroed();
            startup.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
            let mut info: PROCESS_INFORMATION = std::mem::zeroed();
            if CreateProcessW(std::ptr::null(), command.as_mut_ptr(), std::ptr::null(), std::ptr::null(), 0, 0,
                std::ptr::null(), std::ptr::null(), &startup, &mut info) == 0
            {
                eprintln!("clock-check: could not start {} ({})", args[i + 1], shared::last_error());
                std::process::exit(1);
            }
            WaitForSingleObject(info.hProcess, INFINITE);
            CloseHandle(info.hThread);
            CloseHandle(info.hProcess);
        }
    }
}
