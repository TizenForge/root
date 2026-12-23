# Root service lifecycle

The TizenForge Root package has three app entries:

- `<prefix>.root.ui` is the visible owner app with the status and controls.
- `<prefix>.root.install` is a hidden app with the `root` context. It writes the boot
  hook when loader can start it with root access.
- `<prefix>.root.service` is the hidden service entry. The boot hook starts its
  library, `libtizenforge_root_service.so`.

## Boot hook

The install operation replaces `/opt/etc/parseinfo.sh`. It saves the vendor file as
`tizenforge-parseinfo.sh.vendor` in the app data folder with mode `0644`. The hook
contains the marker `TIZENFORGE-ROOT-HOOK`.

The hook reads `Build` and `Model` from `/etc/prd_info.ini` and repeats the vendor
write to `/proc/target_version`. It then gives an embedded, base64-encoded supervisor
to `/bin/bash -c`. The command string avoids the UEP check that refuses an unsigned
script file in `/opt`.

The supervisor copies `TizenForge.Loader.dll`, `libtfloader.so` and
`libtizenforge_root_service.so` from the installed package to
`/opt/etc/tizenforge-root`. It writes the .NET dependencies and runtime configuration
for .NET 6 and .NET 3.1. It selects the runtime from `corerun`, `/usr/bin/dotnet --list-runtimes`
or the runtime folders. It starts the .NET host with `corerun` when it is present, with
`/usr/bin/dotnet-inhouse` or `/usr/bin/dotnet` otherwise. It gives the host
`libtizenforge_root_service.so` and the socket path. If the service exits, the supervisor
sleeps 2 s and starts it again. Service output goes to `/opt/etc/tizenforge-root/service.log`.

## Installation

The UI starts installation with the `sdb-sync-race` method ([sdb-sync-race.md](sdb-sync-race.md)). If that fails, it writes
`root-install.request` in the app data folder and starts the hidden
`<prefix>.root.install` app through loader. The loader's `libtfroot.so` starts this app
only when the persistent root service is active, and exits with an error when the
service is inactive. The hidden app reads the request ID, writes the boot hook as root,
and writes `root-install.status`. The status contains the request ID, the result and an
error text.

The running TV does not run the new hook until the next restart. The UI shows
`Restart the TV` until the TV restarts and the service answers.

## Running service and removal

The service binds `/run/tizenforge-root.sock` and writes the status file described in
[service-protocol.md](service-protocol.md). The UI checks the socket every 2 s and
reads the status file for the right panel.

Removal sends a restore command through the root service. The command copies the
vendor backup to a temporary file, sets mode `0777`, moves it over
`/opt/etc/parseinfo.sh` and runs `sync`. The hook is then gone, but the service
continues until the TV restarts. The UI shows `Removing root`, then `Restart the TV`
with `Start with TV` set to `Off`.

## Failure and recovery

- If removal fails, the UI keeps the removal result and shows `Removal failed` with
  `Check status` and `Close`. It does not offer installation as the default action.
  A new check reports the current state of the hook and service.
- If the service stops answering while the hook is still current, the UI shows
  `No response` and only `Check status`. It does not offer removal until the service
  answers again.
- If installation fails, the UI shows `Root access failed` with `Try again` and
  `Close`. `Try again` opens a new confirmation before it starts installation.
- `Check status` starts a new check. During a check from a pending restart state, the
  UI keeps the pending action until the check finds a different hook or service state.
