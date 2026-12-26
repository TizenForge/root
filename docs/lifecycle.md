# Root service lifecycle

The TizenForge Root package has three app entries:

- `<prefix>.root.ui` is the visible owner app with the status and controls.
- `<prefix>.root.bootstrap` is a hidden owner app. The host CLI starts it through SDB
  to write the boot hook without opening the UI.
- `<prefix>.root.service` is the hidden service entry. The boot hook starts its
  library, `libtizenforge_root_service.so`.

## Boot hook

`/opt/etc/parseinfo.sh` is a small shared AWK dispatcher with the marker
`ROOT-HOOK-DISPATCHER-v1`. Other root tools use the same dispatcher, so TizenForge and Vetro can
share the boot step. The dispatcher repeats the vendor write to `/proc/target_version` from
`/etc/prd_info.ini`, then starts each `*.sh` file in `/opt/etc/root-hooks.d/` in name order in
the background. Its output goes to `/tmp/root-hooks.log`. It starts a hook file with
`/usr/bin/awk -f` when its first line contains `awk`, and with `/bin/sh <` otherwise. The
command string avoids the UEP check that refuses an unsigned script file in `/opt`. The
dispatcher runs only at boot. A hook change needs a restart.

Each tool owns one hook file:

- TizenForge owns `/opt/etc/root-hooks.d/50-tizenforge.sh` with the marker
  `TIZENFORGE-ROOT-HOOK`.
- Vetro owns `/opt/etc/root-hooks.d/40-vetro.sh` and `41-vetro-persist.sh`.

The TizenForge hook file gives the embedded, base64-encoded supervisor to `/bin/bash -c`. The
supervisor copies `TizenForge.Loader.dll`, `libtfloader.so`, `TizenForge.Loader.deps.json`,
`TizenForge.Loader.runtimeconfig.json`, `tfdotnet` and `libtizenforge_root_service.so` from
the installed package to `/opt/etc/tizenforge-root/runtime`. It also writes the .NET 6 and .NET
3.1 dependency and runtime configuration files for the fallback hosts. The supervisor sets the
Smack floor label `_` on the runtime files and folders with `chsmack -a _`, so every context can
execute them without a Smack rule. It creates `/run/tizenforge-root-view` and bind-mounts each
runtime file into the view. It remounts each bind mount read-only on the runtime file too, then
binds the read-only file once more for the slave mount namespaces. UEP accepts the unsigned host
from these read-only `vdfs` mounts, and the view is outside `/opt`, so the rule for the
writeable `/opt` paths does not apply. A lock directory next to the socket holds the pid of the
live supervisor. A second hook run exits before it changes any mount. The supervisor starts a
host without arguments and accepts it when it exits with code 2, the usage exit code of
`tfdotnet`. If direct exec of the dynamic host fails, it starts the host through
`/lib/ld-linux.so.3` or `/lib/ld-linux-armhf.so.3` after the same probe. The supervisor sets
mode `0755` on the runtime copy because a package can lose the executable bit. It selects
`$VIEW/tfdotnet`, `$RUNTIME/tfdotnet` directly and through the loader, `corerun`,
`/usr/bin/dotnet-inhouse`, a dynamic loader with `/usr/bin/dotnet`, or `/usr/bin/dotnet` directly.
It starts the selected host with `TizenForge.Loader.dll`, the library
`libtizenforge_root_service.so`, the base folder and the data folder. `tfdotnet` finds the
CoreCLR runtime of the TV, loads `libcoreclr.so`, and starts the managed host. The host takes
the socket path as its argument. The privilege switch also starts the view host and the package
host directly and through the dynamic loader with the `TizenForge.Loader.dll` of the app package,
and tries the other hosts when a host exits with code 126 or 127. If the service exits, the
supervisor sleeps 2 s and starts it again. Service output goes to
`/opt/etc/tizenforge-root/service.log`.

The canonical vendor backup is `/opt/etc/parseinfo.sh.vendor`. The home app backup
`tizenforge-parseinfo.sh.vendor` in the app data folder is kept for older tools. Install
migrates old hooks and backups:

- A vendor `parseinfo.sh` is saved to the canonical backup.
- An old single-file `TIZENFORGE-ROOT-HOOK` hook is saved as
  `tizenforge-parseinfo.sh.previous` in the app data folder.
- A `VETRO_UPDATE_LOCK_HOOK` or `VETRO_PERSIST_ROOT_HOOK` hook becomes `40-vetro.sh` or
  `41-vetro-persist.sh`, so Vetro keeps its boot work.
- An old `.vetro-orig` or `.physmap-orig` backup is used when the canonical backup is missing.

Install writes files with a temporary file and a rename. Repeated installs do not change
existing files. Install does not overwrite or remove the hook file of another tool.

The owner app cannot write `/opt/etc` or a root-owned hook directory, because of Smack. When
the hook directory is not usable, the `sdb-sync-race` path writes the old single-file
`TIZENFORGE-ROOT-HOOK` hook as a bootstrap fallback. It does not replace a single-file hook of
another tool; it reports an error and asks for a root-capable update. The next root-capable
install moves the fallback to the shared layout.

## Installation

The visible app and the hidden `<prefix>.root.bootstrap` app select the installation method
with the shared backend rule ([sdb-sync-race.md](sdb-sync-race.md#selection)). The legacy
routes in `tizenforge-root-shell` install the hook and save the vendor backup through a root
agent. The UI and the hidden app start that agent through the TV-local SDB loopback. Physmap
writes the hook and backup in the current process after it becomes root. The `sdb-sync-race`
method writes the shared layout when the hook directory is usable, or the single-file hook
otherwise, and verifies the written hook with SDB `sync:` STAT when it cannot read it. If the
selected method fails, the app tries the SDB sync race. A successful install writes
`tizenforge-hook.installed` in the app data folder, and a successful restore removes it. The host CLI pushes a request file with a random token to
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

Removal sends a restore command through the root service. The command removes only the
TizenForge hook file `50-tizenforge.sh`. When another tool hook file remains, it leaves the
shared dispatcher in place. When no hook file remains, it copies the canonical vendor backup,
the app data backup, or the fallback AWK hook to a temporary file, sets mode `0777`, moves it
over `/opt/etc/parseinfo.sh`, removes the empty hook directory and runs `sync`. The hook is
then gone, but the service continues until the TV restarts. The UI shows `Removing root`, then
`Restart the TV` with `Start with TV` set to `Off`. The host CLI `teardown` command runs the
same restore command over SSH (Root) before it removes the packages.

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
