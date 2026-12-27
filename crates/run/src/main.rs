// SPDX-License-Identifier: GPL-3.0-only
//! clockblocker.exe: starts a program with its clock set to another date.
//!
//!   clockblocker.exe --date 2019-01-01T00:00:00 [options] -- "C:\Games\Game\game.exe" -arguments
//!   clockblocker.exe --offset -1years [options] -- "C:\Games\Game\game.exe" -arguments
//!   clockblocker.exe --date 2019-01-01 [options] --attach <pid>
//!
//! Everything after ` -- ` is the program's own command line, exactly as written. The program starts suspended, gets
//! the hook DLL of its architecture (clockblocker_x64.dll or clockblocker_x86.dll, next to this file), then runs.
//! The date moves on from the moment of the start, unless --fixed keeps it. Programs it starts get the same clock.
//! Without --wait this returns once the program runs; with it, when the program ends, with its exit code.
//! The other options are in README.md.
//!
//!   clockblocker.exe --load <pid>
//!
//! Loads this architecture's DLL into a running process: how the other architecture's starter hands over a program.

use std::path::Path;
use std::process::ExitCode;

use clockblocker_shared as shared;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows_sys::Win32::System::Environment::GetCommandLineW;
use windows_sys::Win32::System::SystemInformation::GetSystemTimePreciseAsFileTime;
use windows_sys::Win32::System::Threading::{
    CreateProcessW, GetExitCodeProcess, OpenProcess, ResumeThread, TerminateProcess, WaitForInputIdle, WaitForSingleObject,
    CREATE_SUSPENDED, INFINITE, PROCESS_CREATE_THREAD, PROCESS_INFORMATION, PROCESS_QUERY_INFORMATION, PROCESS_SYNCHRONIZE,
    PROCESS_VM_OPERATION, PROCESS_VM_READ, PROCESS_VM_WRITE, STARTUPINFOW,
};
use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};

const USAGE: &str = "usage: clockblocker.exe --date YYYY-MM-DDTHH:MM:SS | --offset <number><seconds|minutes|hours|days|months|years>
       [--fixed] [--return-after <seconds>] [--late] [--start-in <folder>] [--admin] [--wait]
       -- <program> [arguments]   |   --attach <process id>";

const ERROR_ELEVATION_REQUIRED: i32 = 740;
const ERROR_CANCELLED: i32 = 1223;
/// How long --late waits for the program's first window before it sets the clock anyway.
const LATE_LIMIT_MS: u32 = 30_000;

fn fail(code: u8, message: impl std::fmt::Display) -> ExitCode {
    eprintln!("clockblocker: {message}");
    ExitCode::from(code)
}

#[derive(Default)]
struct Options {
    date: Option<String>,
    offset: Option<String>,
    fixed: bool,
    return_after: Option<u32>,
    late: bool,
    start_in: Option<String>,
    admin: bool,
    wait: bool,
    attach: Option<u32>,
}

impl Options {
    fn read(args: &[String]) -> Result<Self, String> {
        let mut options = Options::default();
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            let mut value = || args.next().cloned().ok_or(format!("{arg} needs a value"));
            match arg.as_str() {
                "--date" => options.date = Some(value()?),
                "--offset" => options.offset = Some(value()?),
                "--fixed" => options.fixed = true,
                "--return-after" => {
                    options.return_after = Some(value()?.parse().ok().filter(|s| *s > 0).ok_or("--return-after needs a number of seconds")?)
                }
                "--late" => options.late = true,
                "--start-in" => options.start_in = Some(value()?),
                "--admin" => options.admin = true,
                "--wait" => options.wait = true,
                "--attach" => options.attach = Some(value()?.parse().map_err(|_| "--attach needs a process id")?),
                other => return Err(format!("unknown option '{other}'\n{USAGE}")),
            }
        }
        Ok(options)
    }

    /// The date the program sees at the real time `now`, as UTC ticks.
    fn date_at(&self, now: i64) -> Result<i64, String> {
        match (&self.date, &self.offset) {
            (Some(date), None) => shared::parse_local_date(date).ok_or(format!("'{date}' is not a date: use YYYY-MM-DDTHH:MM:SS")),
            (None, Some(offset)) => shared::offset_date(now, offset)
                .ok_or(format!("'{offset}' is not an offset: use a number and a unit, such as -1days or -3years")),
            (None, None) => Err("--date or --offset is missing".into()),
            (Some(_), Some(_)) => Err("use --date or --offset, not both".into()),
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--load") => return load(args.get(1)),
        Some("--version") => {
            println!("{}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        _ => {}
    }

    // The program's own command line: the raw text after the first " -- ", so its quoting is kept.
    let raw = unsafe {
        let line = GetCommandLineW();
        let length = (0..).take_while(|&i| *line.add(i) != 0).count();
        String::from_utf16_lossy(std::slice::from_raw_parts(line, length))
    };
    let program = raw.split_once(" -- ").map(|(_, program)| program.trim());
    let own: Vec<String> = args.into_iter().take_while(|a| a != "--").collect();
    let options = match Options::read(&own) {
        Ok(options) => options,
        Err(error) => return fail(2, error),
    };
    if program.is_some() == options.attach.is_some() {
        return fail(2, USAGE);
    }
    let mut now = shared::filetime(0);
    unsafe { GetSystemTimePreciseAsFileTime(&mut now) };
    let now = shared::ticks(now);
    let date = match options.date_at(now) {
        Ok(date) => date,
        Err(error) => return fail(2, error),
    };
    if let Some(folder) = options.start_in.as_deref().filter(|f| !Path::new(f).is_dir()) {
        return fail(2, format!("the folder {folder} was not found"));
    }
    if options.admin {
        return as_administrator(&own, &options, program);
    }

    // The program, and every program it starts, inherits these.
    std::env::set_var(shared::ENV_DATE, date.to_string());
    std::env::set_var(shared::ENV_EPOCH, now.to_string());
    if options.fixed { std::env::set_var(shared::ENV_FIXED, "1") } else { std::env::remove_var(shared::ENV_FIXED) }
    match options.return_after {
        Some(seconds) => std::env::set_var(shared::ENV_RETURN, seconds.to_string()),
        None => std::env::remove_var(shared::ENV_RETURN),
    }

    match (options.attach, program) {
        (Some(pid), _) => attach(pid, &options),
        (None, Some(program)) => start(program, &options),
        (None, None) => fail(2, USAGE),
    }
}

fn start(program: &str, options: &Options) -> ExitCode {
    let Ok(me) = std::env::current_exe() else { return fail(3, "could not find this program's own path") };
    let mut command = shared::wide(program);
    let folder = options.start_in.as_ref().map(shared::wide);
    unsafe {
        let mut startup: STARTUPINFOW = std::mem::zeroed();
        startup.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        let mut info: PROCESS_INFORMATION = std::mem::zeroed();
        if CreateProcessW(std::ptr::null(), command.as_mut_ptr(), std::ptr::null(), std::ptr::null(), 0, CREATE_SUSPENDED,
            std::ptr::null(), folder.as_ref().map_or(std::ptr::null(), |f| f.as_ptr()), &startup, &mut info) == 0
        {
            let error = std::io::Error::last_os_error();
            let hint = if error.raw_os_error() == Some(ERROR_ELEVATION_REQUIRED) { ": it asks for administrator rights, use --admin" } else { "" };
            return fail(3, format!("could not start {program} ({error}){hint}"));
        }
        if options.late {
            ResumeThread(info.hThread);
            // Until its first window waits for input. A program without windows answers at once: it gets a second.
            if WaitForInputIdle(info.hProcess, LATE_LIMIT_MS) == u32::MAX {
                WaitForSingleObject(info.hProcess, 1000);
            }
        }
        if let Err(error) = shared::load_hook(info.hProcess, info.dwProcessId, &me) {
            TerminateProcess(info.hProcess, 1);
            CloseHandle(info.hThread);
            CloseHandle(info.hProcess);
            return fail(4, format!("the date could not be given to the program: {error}"));
        }
        if !options.late {
            ResumeThread(info.hThread);
        }
        CloseHandle(info.hThread);
        finish(info.hProcess, options.wait)
    }
}

/// The rights loading the DLL into a process takes.
const LOAD_RIGHTS: u32 = PROCESS_CREATE_THREAD | PROCESS_QUERY_INFORMATION | PROCESS_VM_OPERATION | PROCESS_VM_READ
    | PROCESS_VM_WRITE | PROCESS_SYNCHRONIZE;

/// --attach: the date for a program that already runs.
fn attach(pid: u32, options: &Options) -> ExitCode {
    let Ok(me) = std::env::current_exe() else { return fail(3, "could not find this program's own path") };
    unsafe {
        let process = OpenProcess(LOAD_RIGHTS, 0, pid);
        if process.is_null() {
            let error = std::io::Error::last_os_error();
            let hint = if error.raw_os_error() == Some(5) { ": if it runs as administrator, use --admin" } else { "" };
            return fail(3, format!("could not open process {pid} ({error}){hint}"));
        }
        if shared::has_hook(pid) {
            CloseHandle(process);
            return fail(5, "that program already runs with a date of its own. Close it and start it again to change the date");
        }
        let result = shared::Handover::new(pid).and_then(|_handover| shared::load_hook(process, pid, &me));
        if let Err(error) = result {
            CloseHandle(process);
            return fail(4, format!("the date could not be given to the program: {error}"));
        }
        finish(process, options.wait)
    }
}

unsafe fn finish(process: HANDLE, wait: bool) -> ExitCode {
    let mut code = 0u32;
    if wait {
        WaitForSingleObject(process, INFINITE);
        GetExitCodeProcess(process, &mut code);
    }
    CloseHandle(process);
    ExitCode::from(code as u8)
}

/// --admin: this same command again, as administrator. Windows asks the player first. Returns what that one returned.
fn as_administrator(own: &[String], options: &Options, program: Option<&str>) -> ExitCode {
    let Ok(me) = std::env::current_exe() else { return fail(3, "could not find this program's own path") };
    let mut parameters: Vec<String> = own.iter().filter(|a| *a != "--admin").map(|a| quote(a)).collect();
    // Windows starts it in its own system folder: name the folder the program would have had.
    if let (None, Some(_), Ok(folder)) = (&options.start_in, program, std::env::current_dir()) {
        parameters.push("--start-in".into());
        parameters.push(quote(&folder.display().to_string()));
    }
    if let Some(program) = program {
        parameters.push("--".into());
        parameters.push(program.into());
    }
    let (verb, file, parameters) = (shared::wide("runas"), shared::wide(&me), shared::wide(parameters.join(" ")));
    unsafe {
        let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_ptr();
        info.lpParameters = parameters.as_ptr();
        info.nShow = 0; // SW_HIDE: its console
        if ShellExecuteExW(&mut info) == 0 {
            let error = std::io::Error::last_os_error();
            return fail(3, if error.raw_os_error() == Some(ERROR_CANCELLED) { "administrator rights were not given".to_string() }
                else { format!("could not start as administrator ({error})") });
        }
        let mut code = 1u32;
        if WaitForSingleObject(info.hProcess, INFINITE) == WAIT_OBJECT_0 {
            GetExitCodeProcess(info.hProcess, &mut code);
        }
        CloseHandle(info.hProcess);
        if code != 0 && !options.wait {
            // Its own message went to a console nobody sees.
            return fail(code as u8, match code {
                3 => "as administrator, the program could not be started or opened",
                4 => "as administrator, the date could not be given to the program",
                5 => "that program already runs with a date of its own. Close it and start it again to change the date",
                _ => "the start as administrator failed",
            });
        }
        ExitCode::from(code as u8)
    }
}

/// An argument as Windows programs read it back: backslashes before a quote are doubled.
fn quote(argument: &str) -> String {
    let mut out = String::from("\"");
    let mut slashes = 0;
    for c in argument.chars() {
        if c == '"' {
            out.push_str(&"\\".repeat(slashes + 1));
        }
        slashes = if c == '\\' { slashes + 1 } else { 0 };
        out.push(c);
    }
    out.push_str(&"\\".repeat(slashes));
    out.push('"');
    out
}

/// `--load <pid>`: this architecture's DLL into that process.
fn load(pid: Option<&String>) -> ExitCode {
    let Some(pid) = pid.and_then(|p| p.parse::<u32>().ok()) else { return fail(2, "--load needs a process id") };
    let dll_name = if shared::IS_X86 { shared::DLL_X86 } else { shared::DLL_X64 };
    let Some(dll) = shared::sibling(dll_name) else { return fail(3, format!("{dll_name} is missing next to this program")) };
    unsafe {
        let process = OpenProcess(LOAD_RIGHTS, 0, pid);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting() {
        assert_eq!(quote(r"D:\My Games\"), r#""D:\My Games\\""#);
        assert_eq!(quote(r#"a"b"#), r#""a\"b""#);
    }

    #[test]
    fn options() {
        let read = |text: &str| Options::read(&text.split(' ').map(String::from).collect::<Vec<_>>());
        assert!(read("--date 2019-01-01 --offset -1days").unwrap().date_at(0).is_err());
        assert!(read("--fixed").unwrap().date_at(0).is_err());
        assert!(read("--date").is_err());
        assert!(read("--return-after 0").is_err());
        assert!(read("--dat 2019-01-01").is_err());
    }
}
