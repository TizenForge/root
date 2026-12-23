# Root service lifecycle

The TizenForge Root package has three app entries:

- `<prefix>.root.ui` is the visible owner app with the status and controls.
- `<prefix>.root.bootstrap` is a hidden owner app. The host CLI starts it through SDB
  to write the boot hook without opening the UI.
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

The visible app and the hidden `<prefix>.root.bootstrap` app both use the
`sdb-sync-race` method ([sdb-sync-race.md](sdb-sync-race.md)). The UI runs the race
directly. The host CLI pushes a request file with a random token to
`/home/owner/share/tmp/sdk_tools/tizenforge-root.bootstrap.request` over SDB, starts
`<prefix>.root.bootstrap` with `appcmd`, and polls for
`tizenforge-root.bootstrap.<token>.ok` or `.failed`. The hidden app reads and removes
the request, runs the race and writes the result. Old result files are removed when a
new request starts.

The installed app writes the boot hook. To make it active, restart the TV. The running
TV does not run the new hook until the next restart. The UI shows `Restart the TV` until
the TV restarts and the service answers. The host CLI stops after the hook is installed
and asks for a restart.


## Running service and removal

The service binds `/run/tizenforge-root.sock` and writes the status file described in
[service-protocol.md](service-protocol.md). The UI checks the socket with TFR1 `PING`
every 2 s and reads the status file for the right panel. Host root access uses TFR1
`EXEC` for app context switches only; host shell commands and file transfers use SSH
(Root) on port 22.

Removal sends a restore command through the root service. The command copies the
vendor backup to a temporary file, sets mode `0777`, moves it over
`/opt/etc/parseinfo.sh` and runs `sync`. The hook is then gone, but the service
continues until the TV restarts. The UI shows `Removing root`, then `Restart the TV`
with `Start with TV` set to `Off`. The host CLI `reset` command runs the same restore
command over SSH (Root) before it removes the packages.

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
