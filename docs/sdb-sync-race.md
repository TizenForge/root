# SDB sync race hook install

The `sdb-sync-race` method writes `/opt/etc/parseinfo.sh` as the SDK user through an SDB sync race. The boot hook then starts the persistent root service. The crate `tizenforge-root-bootstrap` contains `try_sdb_race`, the hook renderer and the hook backup.

The method was measured on an S90C with Tizen 7.0.0 on 2026-12-23:

- Firmware `T-PTMCDEUC-2005.3`
- Build `TIZEN-TRUNK2023-PontusM-HOTFIX-RELEASE_20261113.2`
- Physmap allowlist does not include this firmware.

## Mechanism

`sdbd` runs as the `sdk` user. Its `libsdbd_plugin.so` check `_verify_push` resolves the parent path with `realpath` and accepts paths with the prefix `/home/owner/share/tmp/sdk_tools` or `/opt/usr/home/owner/share/tmp/sdk_tools`. The check does not require a slash boundary after the prefix.

The method toggles `/home/owner/share/tmp/sdk_tools/race` between a real directory and a symbolic link to `/opt/etc`. A push to `.../race/parseinfo.sh` with mode `0777` passes the path check while `race` is a directory. The push writes `/opt/etc/parseinfo.sh` when the directory is replaced by the symbolic link before `sdbd` opens the target.

A direct symbolic-link push is refused. Pull operations check the path again and cannot read outside `sdk_tools`.

## Hook

The shared boot hook is an AWK dispatcher at `/opt/etc/parseinfo.sh` with the marker
`ROOT-HOOK-DISPATCHER-v1`. It repeats the vendor write to `/proc/target_version` from the
`Build` and `Model` lines of `/etc/prd_info.ini`. It then starts each hook file in
`/opt/etc/root-hooks.d/` in the background. TizenForge owns `50-tizenforge.sh` with the marker
`TIZENFORGE-ROOT-HOOK`; the hook file starts the supervisor from `tizenforge-root-bootstrap`,
and the supervisor starts `libtizenforge_root_service.so` through the .NET host. See
[lifecycle.md](lifecycle.md) and [service-protocol.md](service-protocol.md). The AWK syntax
avoids the UEP signature check that refuses unsigned shell scripts in `/opt`.

`/usr/lib/systemd/system/AT-HUB.service` runs `/opt/etc/parseinfo.sh` as root at boot. A hook
change needs a restart; the dispatcher has no file watcher.

The owner app cannot read or write `/opt/etc/parseinfo.sh`, because Smack denies it. The
canonical vendor backup is `/opt/etc/parseinfo.sh.vendor`; it is written by root-capable
installs. The `sdb-sync-race` method cannot create files in `/opt/etc` or in a root-owned hook
directory. When the hook directory does not exist or is not writable, the method writes the old
single-file `TIZENFORGE-ROOT-HOOK` hook as a bootstrap fallback. It does not overwrite a
single-file hook of Vetro; it reports an error and asks for a root-capable update. A root
install later converts the backup files and hooks to the shared layout and writes
`/opt/etc/parseinfo.sh.vendor`. The host CLI starts the hidden `<prefix>.root.bootstrap` app
through an SDB marker in `/home/owner/share/tmp/sdk_tools`. The new hook starts at the next TV
restart.

The UI and the hidden app select the method by the TV. A build before November 2026 uses the legacy `tizenforge-root-shell` routes (archive on Tizen 4-9, `vddebugmenu` on Tizen 10). The physmap firmware allowlist uses `tizenforge-root-physmap`. Other firmware uses the SDB sync race. If the selected method fails, the UI and hidden app try the SDB sync race as the last fallback. The legacy routes and physmap run as root and save the vendor backup first. The SDB sync race writes the canonical vendor backup only when it can read the current vendor script or a legacy backup. On monitor-only firmware (`T-PTMLWWC-1740.x`), physmap roots only the current process and skips the boot hook, and the apps use the SDB sync race as the fallback.

## Vendor script and fallback restore hook

The vendor `/opt/etc/parseinfo.sh` read on the tested S90C has this content:

```sh
#!/bin/bash
Repoinfo=$(cat /etc/prd_info.ini |grep "Build=" | cut -d "=" -f2 | cut -d";" -f1)
REPO=${Repoinfo%*;*}
Modelinfo=$(cat /etc/prd_info.ini |grep "Model=" | cut -d "=" -f2 | cut -d";" -f1)
MODEL=${Modelinfo%*;*}
echo "__${REPO}__${MODEL}" > /proc/target_version

##UEP530x0f8c117bc99ed927f0c57aadd1ad6f965b4f14049dd309f1b7ad4316257e4d90ef7c0a38ed7fe99421a414a3f2f0c2fb01576974a6a80f4bc58ddcc9ce4d984cb60fcc422b49ee45480d0050567468b34b4042e40712d29b339aca00a8a76c0fa26499d3e5b17e1f1463ac07a4dfa5f7c5131708a56154e95d4bc7d95f49e9df00dd2bab15b1c14070a408f48fc6536a51a0e96877e9bb7580b9cff5e869ab68ddb0232c5714ca33e8a9451028194b9d0bd0cffe93c54d7485b80f0894845a1f10c0ae9895bda3892388e1c232a497d87b05de8dfa5fc2fae07301fe8f584c5fadb2e8880538473c4405d18cd2c456e48edfa6fcb0e80cab39042bd829b8d272AAACAg==:UEP
```

The `##UEP...:UEP` line is a UEP signature. Editing the content invalidates the signature. The signature is tied to the file content, the signing key, the firmware, and the model version. It does not depend on the TV serial number. A copy recorded from one TV can therefore fail on another firmware or model. The file also cannot be installed as an unsigned shell script in `/opt`, because UEP refuses it.

The owner-context `sdb-sync-race` path can overwrite the hook before it has root, and Smack
denies it a read of the vendor file. It cannot save the canonical vendor backup. When removal
finds no backup, it restores a fallback AWK hook instead. The fallback uses
`#!/usr/bin/awk -f` to pass UEP, reads `Build` and `Model` from `/etc/prd_info.ini`, and writes
`__<Build>__<Model>\n` to `/proc/target_version`. It writes only when both values are present.
It does not start the root service and it has no TIZENFORGE marker. It also does not restore any
extra vendor behavior that another firmware script may contain. Restore prefers the backup for
that reason. Removal removes only `50-tizenforge.sh`; the shared dispatcher stays when another
tool hook file remains.

## Selection

`tizenforge-root-shell` selects the backend in `src/shell/platform.rs`:

1. The `TIZENFORGE_ROOT_BACKEND` environment variable forces `archive`, `vddebugmenu`, `physmap` or `sdb-sync-race`.
2. The physmap firmware allowlist selects `physmap`.
3. A build date before November 2026 uses the legacy platform selection: Tizen 10 selects `vddebugmenu`, and other versions use the archive route.
4. Other firmware uses `sdb-sync-race` as the fallback. This includes builds from November 2026 or later and firmware with no readable build date.

The UI and the hidden `<prefix>.root.bootstrap` app use this selection. If the selected method fails, they fall back to `sdb-sync-race`. Monitor-only firmware (`T-PTMLWWC-1740.x`) uses this fallback after physmap skips the boot hook.
