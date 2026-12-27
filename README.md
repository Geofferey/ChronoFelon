# Chrono Felon

A small date-and-time changer for games that need one. It starts a game with its clock set to another date, the way
[RunAsDate](https://www.nirsoft.net/utils/run_as_date.html) does, so a game that refuses to run (or misbehaves) once a
certain date has passed will run. It needs no administrator rights, and it writes nothing into the game's folder.

The program is **`clockblocker.exe`**. Built for [Americas Launcher](https://github.com/isaac-btw/AmericasLauncher),
but it is a stand-alone command-line tool and needs nothing else.

GPL-3.0-only.

## Why

Some games check the date and stop working, or depend on a licence or signing date that has since expired. A game like
that runs again if its clock is set back. Chrono Felon does only that, to one game, for as long as it runs — it does not
change the system clock, so everything else on the PC keeps the real time.

## What it does

- Sets the date a single game sees, in **local time**.
- The clock **moves on** from the moment the game started, so time still passes inside the game. `--fixed` keeps it
  frozen at the date instead.
- Covers **64-bit and 32-bit** games.
- Follows a game that runs **behind a launcher of its own**: the launcher and the game it starts get the same clock.
- Gives the date to a program that **already runs**, if you prefer (`--attach`).
- Needs **no administrator rights** (unless the game itself does: `--admin`) and leaves the **game's files untouched**.

## Usage

```
clockblocker.exe --date 2019-01-01T00:00:00 [options] -- "C:\Games\Game\game.exe" -arguments
clockblocker.exe --offset -3years [options] -- "C:\Games\Game\game.exe" -arguments
clockblocker.exe --date 2019-01-01 [options] --attach <process id>
```

| Part | Meaning |
| --- | --- |
| `--date` | The date the game sees, local time, `YYYY-MM-DDTHH:MM:SS`. A space works in place of the `T`; the time is optional (midnight). |
| `--offset` | Instead of `--date`: a date counted from now, such as `-1days`, `+2hours` or `-3years`. Units: seconds, minutes, hours, days, months, years. |
| `--fixed` | Keep the clock at that date. Without it, the clock runs on from the date as normal. |
| `--return-after N` | The program sees the real date again after `N` seconds. Each program counts from its own start. |
| `--late` | Set the date once the program's first window is up, instead of before the program runs. |
| `--start-in` | The folder the program starts in. Without it, the current folder. |
| `--admin` | Start the program as administrator. Windows asks first. |
| `--attach` | Instead of a program: the process id of one that already runs. Its date can be set once. |
| `--version` | Print the version. |
| `--wait` | Return when the game ends, with its exit code. Without it, return once the game is running. |
| `-- …` | Everything after ` -- ` is the game's own command line, exactly as written (quote paths with spaces). |

Example — start a game as if it were New Year's Day 2019, and wait for it to close:

```
clockblocker.exe --date 2019-01-01T08:00:00 --wait -- "C:\Games\Red Dead Redemption 2\Launcher.exe"
```

### Coming from RunAsDate

| RunAsDate | Here |
| --- | --- |
| Absolute date/time | `--date` |
| Relative date/time | `--offset` |
| Parameters | after the program, behind ` -- ` |
| Start in folder | `--start-in` |
| Move the time forward according to the real time | the default; `--fixed` turns it off |
| Return to the current date/time after | `--return-after` |
| Immediate mode | the default; `--late` turns it off |
| Attach to process | `--attach` |
| Run as administrator | `--admin` |

### Exit codes

`0` the program runs (with `--wait`: its own code), `2` wrong options, `3` the program could not be started or opened,
`4` the date could not be given to it, `5` it already runs with a date of its own.

## How it works

`clockblocker.exe` starts the game **suspended**, loads a small hook DLL into it, then lets it run. The DLL answers the
game's clock calls with the chosen date:

- `GetSystemTimeAsFileTime`, `GetSystemTimePreciseAsFileTime`, `GetSystemTime`, `GetLocalTime` (in `kernelbase.dll`)
- `NtQuerySystemTime` (in `ntdll.dll`)

The C runtime's own clock (`time()`, `std::chrono`, Rust's `SystemTime::now`) goes through those, so it is covered too.
The hooks live only in the game's own memory; nothing on disk is changed.

**Behind a launcher.** The DLL also hooks the game's `CreateProcessW` / `CreateProcessA`, so any program the game
starts is created suspended, given the DLL, and then let go. A game that runs through a launcher of its own (the
launcher starts the real game) keeps the same clock all the way through.

**A program that already runs** has no environment from the starter, so `--attach` leaves the settings in shared memory
named after its process id, where the DLL finds them.

**Both architectures.** The DLL is built for x64 and x86. A 64-bit `clockblocker.exe` starting a 32-bit game hands the
job to `clockblocker-x86.exe` (and the other way round), so one call handles whichever the game is.

## Build

Needs the [Rust toolchain](https://rustup.rs/) with both Windows targets and PowerShell 7:

```
rustup target add x86_64-pc-windows-msvc i686-pc-windows-msvc
pwsh -File build.ps1
```

`dist\` then holds what a release ships:

| File | What |
| --- | --- |
| `clockblocker.exe` | the 64-bit program |
| `clockblocker-x86.exe` | the 32-bit program (for 32-bit games) |
| `clockblocker_x64.dll`, `clockblocker_x86.dll` | the hook DLLs |
| `SHA256SUMS.txt` | their checksums |
| `clock-check.exe`, `clock-check-x86.exe` | the test program (below) |

### Layout

| Crate | What |
| --- | --- |
| `crates/shared` | the settings passed through the environment, parsing the date, loading the DLL across architectures |
| `crates/hook` | the hook DLL |
| `crates/run` | `clockblocker.exe` |
| `crates/clock-check` | a test program that prints the date each clock call returns |

## Testing

`pwsh -File test.ps1` checks every option but `--admin` with the test program, 64-bit and 32-bit (build first).
`cargo test` covers the relative dates and the option parsing. By hand:

`clock-check` prints the date each clock call returns, one line each. Run it under `clockblocker` and read the dates:

```
dist\clockblocker.exe --date 2019-01-01T08:30:00 --fixed --wait -- "dist\clock-check.exe"
```

`clock-check.exe --spawn <program> [args]` prints its dates and then starts another program, to check that a game
started behind a launcher gets the clock as well:

```
dist\clockblocker.exe --date 2019-01-01 --fixed --wait -- "dist\clock-check.exe" --spawn "dist\clock-check.exe"
```

Both the parent and the child should report the same faked date. Run `clock-check-x86.exe` to check the 32-bit path.

## A note on antivirus

Chrono Felon loads its DLL into the game the usual way (`CreateRemoteThread` + `LoadLibrary`) and patches the clock
functions in the game's memory. These are ordinary techniques, but they are also what antivirus software watches for, so
a fresh unsigned build may be flagged until it earns a reputation. It does not touch the system clock, other programs,
or any file on disk.

## Credits

The approach follows NirSoft's RunAsDate. Chrono Felon is an independent, open-source reimplementation and is not
affiliated with NirSoft, and it is not affiliated with or endorsed by any game or its publisher.
