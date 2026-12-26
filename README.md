# Chrono Felon

A small date-and-time changer for games that need one, built for Americas Launcher. It starts a game with its clock
set to another date, the way RunAsDate does, so a game that checks the date runs. No administrator rights, and it
changes nothing in the game's folder.

The program is `clockblocker.exe`. GPL-3.0-only.

## How it works

`clockblocker.exe` starts the game suspended, loads a hook DLL into it, then lets it run. The DLL answers the game's
clock calls (`GetSystemTimeAsFileTime`, `GetSystemTimePreciseAsFileTime`, `GetSystemTime`, `GetLocalTime`,
`NtQuerySystemTime`, and so the C runtime's clock too) with the chosen date. By default the clock moves on from the
moment the game started; `--fixed` keeps it still. A program the game starts gets the DLL and the same clock, so a
game that runs behind a launcher of its own is covered. The hook is set where `kernelbase.dll` holds each function;
nothing in the game's files on disk is touched.

Both architectures are built, so a 64-bit or a 32-bit game works. A 64-bit `clockblocker.exe` hands a 32-bit game to
`clockblocker-x86.exe`, and the other way round.

## Use

```
clockblocker.exe --date 2019-01-01T00:00:00 [--fixed] [--wait] -- "C:\Games\Game\game.exe" -arguments
```

Everything after ` -- ` is the game's own command line, exactly as written. `--date` is local time,
`YYYY-MM-DDTHH:MM:SS` (a space works for the T; the time is optional). `--wait` returns when the game ends, with its
exit code; without it, once the game is running.

## Build

Needs the Rust toolchain with both Windows targets:

```
rustup target add x86_64-pc-windows-msvc i686-pc-windows-msvc
pwsh -File build.ps1
```

`dist\` then holds `clockblocker.exe`, `clockblocker-x86.exe`, `clockblocker_x64.dll`, `clockblocker_x86.dll` and
`SHA256SUMS.txt`, plus `clock-check.exe` / `clock-check-x86.exe` for testing.

## Testing

`clock-check` prints the date each clock call returns, one line each. Run it under `clockblocker` and check the dates:

```
dist\clockblocker.exe --date 2019-01-01T08:30:00 --fixed --wait -- "dist\clock-check.exe"
```

`clock-check.exe --spawn <program>` starts another program after printing, to check a game started behind a launcher.
