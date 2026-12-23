# Root service lifecycle

The TizenForge Root package has three app entries:

- `<prefix>.root.ui` is the visible owner app with the status and controls.
- `<prefix>.root.bootstrap` is a hidden owner app. The host CLI starts it through SDB
  to write the boot hook without opening the UI.
- `<prefix>.root.service` is the hidden service entry. The boot hook starts its
  library, `libtizenforge_root_service.so`.

## Boot hook

The install operation replaces `/opt/etc/parseinfo.sh` with the hook that contains the marker
`TIZENFORGE-ROOT-HOOK`. The owner app cannot read the vendor file because Smack denies it. A
root install saves the vendor file as `tizenforge-parseinfo.sh.vendor`, and the owner-context
sdb-sync-race install overwrites the hook without a backup. The legacy root routes in
`tizenforge-root-shell` (archive, vddebugmenu and session) and `tizenforge-root-physmap`
call the shared root hook install when the TizenForge Root package is present, so they also
save the vendor backup. Removal restores the backup when it exists, or a fallback AWK hook
that repeats the `/proc/target_version` write. See
[sdb-sync-race.md](sdb-sync-race.md#vendor-script-and-fallback-restore-hook) for the observed
vendor script and the UEP reasoning behind the fallback.

The installation method depends on the TV ([sdb-sync-race.md](sdb-sync-race.md#selection)).
A build before November 2026 uses the legacy archive or debug menu route. The physmap firmware
allowlist uses physmap. Other firmware uses the SDB sync race. When the selected method fails,
the app tries the SDB sync race as the last fallback. Only the SDB sync race fallback cannot
save the vendor backup.

Firmware `T-PTMLWWC-1740.x` is monitor-only for physmap. Physmap roots only the current
process and skips the boot hook. The apps then use the SDB sync race as the fallback.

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

The visible app and the hidden `<prefix>.root.bootstrap` app select the installation method
with the shared backend rule ([sdb-sync-race.md](sdb-sync-race.md#selection)). The legacy
routes in `tizenforge-root-shell` install the hook and save the vendor backup through a root
agent. The UI and the hidden app start that agent through the TV-local SDB loopback. Physmap
writes the hook and backup in the current process after it becomes root. The `sdb-sync-race`
method overwrites the hook without a backup and verifies the written hook with SDB `sync:`
STAT. If the selected method fails, the app tries the SDB sync race. A successful install
writes `tizenforge-hook.installed` in the app data folder, and a successful restore removes
it. The host CLI pushes a request file with a random token to
`/home/owner/share/tmp/sdk_tools/tizenforge-root.bootstrap.request` over SDB, starts
`<prefix>.root.bootstrap` with `appcmd`, and waits for
`tizenforge-root.bootstrap.<token>.ok` or `.failed`. The hidden app reads and removes
the request, runs the install and writes the result. Old result files are removed when a
new request starts. The request can also name the boot Home app. After the install, the
hidden app writes the boot keys with the shared Home API of `tizenforge-packages`.
That write needs no root. The Home key still changes in the second stage with root.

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
vendor backup, or decodes the fallback AWK hook, to a temporary file, sets mode `0777`,
moves it over `/opt/etc/parseinfo.sh` and runs `sync`. The hook is then gone, but the service
continues until the TV restarts. The UI shows `Removing root`, then `Restart the TV`
with `Start with TV` set to `Off`. The host CLI `teardown` command runs the same restore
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
