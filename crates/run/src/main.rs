// SPDX-License-Identifier: GPL-3.0-only
//! clockblocker.exe: starts a program with its clock set to another date.
//!
//!   clockblocker.exe --date 2019-01-01T00:00:00 [--fixed] [--wait] -- "C:\Games\Game\game.exe" -arguments
//!
//! Everything after ` -- ` is the program's own command line, exactly as written. The program starts suspended, gets
//! the hook DLL of its architecture (clockblocker_x64.dll or clockblocker_x86.dll, next to this file), then runs.
//! The date moves on from the moment of the start, unless --fixed keeps it. Programs it starts get the same clock.
//! Without --wait this returns once the program runs; with it, when the program ends, with its exit code.
//!
//!   clockblocker.exe --load <pid>
//!
//! Loads this architecture's DLL into a running process: how the other architecture's starter hands over a program.

use std::process::ExitCode;

use clockblocker_shared as shared;
use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::System::Environment::GetCommandLineW;
use windows_sys::Win32::System::SystemInformation::GetSystemTimePreciseAsFileTime;
use windows_sys::Win32::System::Threading::{
    CreateProcessW, GetExitCodeProcess, OpenProcess, ResumeThread, TerminateProcess, WaitForSingleObject, CREATE_SUSPENDED,
    INFINITE, PROCESS_CREATE_THREAD, PROCESS_INFORMATION, PROCESS_QUERY_INFORMATION, PROCESS_VM_OPERATION,
    PROCESS_VM_READ, PROCESS_VM_WRITE, STARTUPINFOW,
};

fn fail(code: u8, message: impl std::fmt::Display) -> ExitCode {
    eprintln!("clockblocker: {message}");
    ExitCode::from(code)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--load") {
        return load(args.get(1));
    }

    // The program's own command line: the raw text after the first " -- ", so its quoting is kept.
    let raw = unsafe {
        let line = GetCommandLineW();
        let length = (0..).take_while(|&i| *line.add(i) != 0).count();
        String::from_utf16_lossy(std::slice::from_raw_parts(line, length))
    };
    let Some((_, program)) = raw.split_once(" -- ") else {
        return fail(2, "usage: clockblocker.exe --date YYYY-MM-DDTHH:MM:SS [--fixed] [--wait] -- <program> [arguments]");
    };
    let options: Vec<&str> = args.iter().map(String::as_str).take_while(|a| *a != "--").collect();
    let Some(date) = options.iter().position(|a| *a == "--date").and_then(|i| options.get(i + 1)) else {
        return fail(2, "--date is missing");
    };
    if shared::parse_local_date(date).is_none() {
        return fail(2, format!("'{date}' is not a date: use YYYY-MM-DDTHH:MM:SS"));
    }
    let fixed = options.contains(&"--fixed");
    let wait = options.contains(&"--wait");

    // The program, and every program it starts, inherits these.
    let mut now = shared::filetime(0);
    unsafe { GetSystemTimePreciseAsFileTime(&mut now) };
    std::env::set_var(shared::ENV_DATE, date);
    std::env::set_var(shared::ENV_EPOCH, shared::ticks(now).to_string());
    if fixed { std::env::set_var(shared::ENV_FIXED, "1") } else { std::env::remove_var(shared::ENV_FIXED) }

    let Ok(me) = std::env::current_exe() else { return fail(3, "could not find this program's own path") };
    let mut command = shared::wide(program.trim());
    unsafe {
        let mut startup: STARTUPINFOW = std::mem::zeroed();
        startup.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        let mut info: PROCESS_INFORMATION = std::mem::zeroed();
        if CreateProcessW(std::ptr::null(), command.as_mut_ptr(), std::ptr::null(), std::ptr::null(), 0, CREATE_SUSPENDED,
            std::ptr::null(), std::ptr::null(), &startup, &mut info) == 0
        {
            return fail(3, format!("could not start {} ({})", program.trim(), shared::last_error()));
        }
        if let Err(error) = shared::load_hook(info.hProcess, info.dwProcessId, &me) {
            TerminateProcess(info.hProcess, 1);
            CloseHandle(info.hThread);
            CloseHandle(info.hProcess);
            return fail(4, format!("the date could not be given to the program: {error}"));
        }
        ResumeThread(info.hThread);
        CloseHandle(info.hThread);
        let mut code = 0u32;
        if wait {
            WaitForSingleObject(info.hProcess, INFINITE);
            GetExitCodeProcess(info.hProcess, &mut code);
        }
        CloseHandle(info.hProcess);
        ExitCode::from(code as u8)
    }
}

/// `--load <pid>`: this architecture's DLL into that process.
fn load(pid: Option<&String>) -> ExitCode {
    let Some(pid) = pid.and_then(|p| p.parse::<u32>().ok()) else { return fail(2, "--load needs a process id") };
    let dll_name = if shared::IS_X86 { shared::DLL_X86 } else { shared::DLL_X64 };
    let Some(dll) = shared::sibling(dll_name) else { return fail(3, format!("{dll_name} is missing next to this program")) };
    unsafe {
        let rights = PROCESS_CREATE_THREAD | PROCESS_QUERY_INFORMATION | PROCESS_VM_OPERATION | PROCESS_VM_READ | PROCESS_VM_WRITE
            | windows_sys::Win32::System::Threading::PROCESS_SYNCHRONIZE;
        let process = OpenProcess(rights, 0, pid);
        if process.is_null() {
            return fail(3, format!("could not open process {pid} ({})", shared::last_error()));
        }
        let result = shared::load_into(process, &dll);
        CloseHandle(process);
        match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => fail(4, error),
        }
    }
}
